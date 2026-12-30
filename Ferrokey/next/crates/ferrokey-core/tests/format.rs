//! The FKV1 bytes must stay what the old app reads and writes.

use ferrokey_core::entry::Entry;
use ferrokey_core::vault::{KdfParams, OpenVault, VaultError};

const RAW: &[u8] = include_bytes!("data/test.fkv");
/// Cheap but valid for argon2.
const FAST: KdfParams = KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 };

/// A sealed FAST vault holding one login.
fn vault(password: &str) -> (OpenVault, Vec<u8>) {
    let mut v = OpenVault::create(password, FAST).unwrap();
    let mut e = Entry::new("Discord", 1);
    e.password = "s3cret".into();
    v.data.entries.push(e);
    let raw = v.seal().unwrap();
    (v, raw)
}

/// `raw` with the KDF settings in its header replaced.
fn with_kdf(raw: &[u8], m: u32, t: u32, p: u32) -> Vec<u8> {
    let mut out = raw.to_vec();
    out[5..9].copy_from_slice(&m.to_le_bytes());
    out[9..13].copy_from_slice(&t.to_le_bytes());
    out[13..17].copy_from_slice(&p.to_le_bytes());
    out
}

#[test]
fn roundtrip_and_wrong_password() {
    let (v, raw) = vault("hunter2");
    let v2 = OpenVault::open(&raw, "hunter2").unwrap();
    assert_eq!(v2.data.entries[0].password, "s3cret");
    assert_eq!(v2.reopen(&raw).unwrap().data.entries[0].password, "s3cret");
    assert!(matches!(OpenVault::open(&raw, "wrong"), Err(VaultError::WrongPassword)));
    assert_eq!(VaultError::WrongPassword.to_string(), "wrong master password, or the vault file is damaged");

    // Tampering with anything in the header or the ciphertext must be detected.
    for i in [9, 17, 33, 57, raw.len() - 1] {
        let mut bad = raw.clone();
        bad[i] ^= 2;
        assert!(matches!(OpenVault::open(&bad, "hunter2"), Err(VaultError::WrongPassword)), "byte {i}");
        assert!(matches!(v.reopen(&bad), Err(VaultError::WrongPassword)), "byte {i}");
    }
}

#[test]
fn change_password_works() {
    let (mut v, old_raw) = vault("old");
    v.change_password("new").unwrap();
    let raw = v.seal().unwrap();
    assert!(matches!(OpenVault::open(&raw, "old"), Err(VaultError::WrongPassword)));
    assert_eq!(OpenVault::open(&raw, "new").unwrap().data.entries[0].password, "s3cret");
    assert_ne!(&raw[17..33], &old_raw[17..33], "new salt");
    assert_eq!(&raw[..17], &old_raw[..17], "same settings");
    // The key held here moved on too.
    assert!(v.reopen(&raw).is_ok());
    assert!(matches!(v.reopen(&old_raw), Err(VaultError::WrongPassword)));
}

#[test]
fn opens_a_vault_made_by_the_old_app() {
    let v = OpenVault::open(RAW, "correct horse battery").unwrap();
    let e = &v.data.entries[0];
    assert_eq!((e.title.as_str(), e.username.as_str(), e.password.as_str()), ("Discord", "alice", "s3cret"));
    assert_eq!(e.urls, ["https://discord.com/login"]);
    assert_eq!(&v.seal().unwrap()[..33], &RAW[..33]); // same header up to the nonce
}

#[test]
fn default_settings_match_the_old_app() {
    assert_eq!(KdfParams::default(), KdfParams { m_cost: 65536, t_cost: 3, p_cost: 4 });
}

#[test]
fn every_seal_uses_a_fresh_nonce() {
    let (v, raw) = vault("pw");
    let again = v.seal().unwrap();
    assert_eq!(&raw[..33], &again[..33]);
    assert_ne!(&raw[33..57], &again[33..57]);
}

#[test]
fn unusual_master_passwords() {
    for pw in ["pässwörd 🔑 ñ", "  spaces kept  "] {
        let raw = OpenVault::create(pw, FAST).unwrap().seal().unwrap();
        assert!(OpenVault::open(&raw, pw).is_ok());
        assert!(matches!(OpenVault::open(&raw, pw.trim_end()), Err(VaultError::WrongPassword)) || pw.trim_end() == pw);
    }
}

#[test]
fn every_cut_off_file_is_an_error() {
    // Shorter than a header and a tag.
    for n in 0..73 {
        assert!(OpenVault::open(&RAW[..n], "x").is_err(), "{n}");
    }
    // Longer ones reach decryption, so use the right password: it must not be what fails them.
    let (_, raw) = vault("pw");
    assert!(OpenVault::open(&raw, "pw").is_ok());
    for n in 0..raw.len() {
        assert!(OpenVault::open(&raw[..n], "pw").is_err(), "{n}");
    }
}

#[test]
fn emoji_accents_and_spaces_survive() {
    let (mut v, _) = vault("pw");
    let e = &mut v.data.entries[0];
    e.title = "  Café 🎮  ".into();
    e.username = " zoë@exämple.com ".into();
    e.password = "  pässwörd 🔑 ñ  ".into();
    let back = OpenVault::open(&v.seal().unwrap(), "pw").unwrap();
    let e = &back.data.entries[0];
    assert_eq!(
        (e.title.as_str(), e.username.as_str(), e.password.as_str()),
        ("  Café 🎮  ", " zoë@exämple.com ", "  pässwörd 🔑 ñ  ")
    );
}

#[test]
fn open_other_refuses_a_changed_salt() {
    let (v, raw) = vault("pw");
    let mut bad = raw.clone();
    bad[17] ^= 1;
    assert!(v.open_other(&bad).unwrap().is_none());
}

#[test]
fn other_files_and_versions_are_named() {
    let (v, raw) = vault("pw");
    let mut not_ours = raw.clone();
    not_ours[0] = b'X';
    let mut newer = raw.clone();
    newer[4] = 2;
    for (bytes, want) in [
        (&not_ours[..], "NotAVault"),
        (&raw[..72], "NotAVault"), // shorter than a header and a tag
        (&newer[..], "UnsupportedVersion(2)"),
    ] {
        assert_eq!(format!("{:?}", OpenVault::open(bytes, "pw").unwrap_err()), want);
        assert_eq!(format!("{:?}", v.reopen(bytes).unwrap_err()), want);
        assert_eq!(format!("{:?}", v.open_other(bytes).unwrap_err()), want);
    }
}

#[test]
fn absurd_settings_are_refused_before_any_work() {
    let (v, raw) = vault("pw");
    for (m, t, p) in [(2 * 1024 * 1024 + 1, 1, 1), (64, 51, 1), (64, 1, 0), (64, 1, 65), (u32::MAX, 1, 1)] {
        let bad = with_kdf(&raw, m, t, p);
        assert!(matches!(OpenVault::open(&bad, "pw"), Err(VaultError::UnsafeSettings)), "{m} {t} {p}");
        assert!(matches!(v.reopen(&bad), Err(VaultError::UnsafeSettings)), "{m} {t} {p}");
        assert!(matches!(v.open_other(&bad), Err(VaultError::UnsafeSettings)), "{m} {t} {p}");
        let kdf = KdfParams { m_cost: m, t_cost: t, p_cost: p };
        assert!(matches!(OpenVault::create("pw", kdf), Err(VaultError::UnsafeSettings)), "{m} {t} {p}");
    }
    // The limits themselves are allowed (the 2 GiB one is too big to try here).
    for (m, t, p) in [(64, 50, 1), (512, 1, 64)] {
        assert!(matches!(OpenVault::open(&with_kdf(&raw, m, t, p), "pw"), Err(VaultError::WrongPassword)));
    }
}

#[test]
fn settings_argon2_rejects_are_an_error() {
    let (_, raw) = vault("pw");
    // Too little memory, too little for the lanes, no passes.
    for (m, t, p) in [(0, 1, 1), (7, 1, 1), (31, 1, 4), (64, 0, 1)] {
        let bad = with_kdf(&raw, m, t, p);
        assert!(matches!(OpenVault::open(&bad, "pw"), Err(VaultError::UnsafeSettings)), "{m} {t} {p}");
    }
}

#[test]
fn reopen_only_takes_this_vault() {
    let (v, _) = vault("pw");
    // Same password, another salt.
    let (_, other) = vault("pw");
    assert!(matches!(v.reopen(&other), Err(VaultError::WrongPassword)));
}

#[test]
fn verify_password() {
    let (v, _) = vault("pw ");
    assert!(v.verify_password("pw ").unwrap());
    assert!(!v.verify_password("pw").unwrap());
    assert!(!v.verify_password("").unwrap());
}

#[test]
fn open_other_reads_copies_from_before_the_last_three_changes() {
    let (mut v, first) = vault("p0");
    let mut copies = vec![first];
    for pw in ["p1", "p2", "p3"] {
        v.change_password(pw).unwrap();
        copies.push(v.seal().unwrap());
    }
    for (i, copy) in copies.iter().enumerate() {
        let (data, current) = v.open_other(copy).unwrap().unwrap();
        assert_eq!(data.entries[0].password, "s3cret");
        assert_eq!(current, i == 3, "copy {i}");
    }
    // The old keys travel inside the file.
    let reread = OpenVault::open(&copies[3], "p3").unwrap();
    assert!(reread.open_other(&copies[0]).unwrap().is_some());

    v.change_password("p4").unwrap();
    assert!(v.open_other(&copies[0]).unwrap().is_none());
    assert!(v.open_other(&copies[1]).unwrap().is_some());
    assert!(v.open_other(&vault("p4").1).unwrap().is_none());
}

#[test]
fn debug_shows_no_secrets() {
    let (mut v, _) = vault("hunter2");
    v.change_password("correct horse").unwrap();
    let s = format!("{v:?} {:?}", KdfParams::default());
    assert!(!s.contains("hunter2") && !s.contains("correct horse") && !s.contains("s3cret"), "{s}");
    assert!(!s.contains("key") && !s.contains("salt"), "{s}");
}
