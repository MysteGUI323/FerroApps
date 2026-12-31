//! Sealing and opening `FKV1` bytes.
//!
//! Layout (all integers little-endian):
//!   magic  "FKV1"            4 bytes
//!   version                  1 byte
//!   argon2 m_cost (KiB)      4 bytes
//!   argon2 t_cost            4 bytes
//!   argon2 p_cost            4 bytes
//!   salt                    16 bytes
//!   nonce (XChaCha20)       24 bytes
//!   ciphertext + tag        rest
//!
//! The whole header is authenticated as AAD, so nobody can quietly
//! weaken the KDF parameters in the file.

use std::fmt::{self, Write as _};
use std::io;

use argon2::{Algorithm, Argon2, Block, Params, Version};
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use zeroize::Zeroizing;

use crate::entry::VaultData;

/// The fewest characters a new master password may have.
pub const MIN_PASSWORD: usize = 10;

const MAGIC: &[u8; 4] = b"FKV1";
const VERSION: u8 = 1;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const HEADER_LEN: usize = 4 + 1 + 12 + SALT_LEN + NONCE_LEN;
/// How many earlier keys to keep for phones that haven't synced since.
const OLD_KEYS: usize = 3;

type Key = Zeroizing<[u8; 32]>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KdfParams {
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl Default for KdfParams {
    /// 64 MiB, 3 passes, 4 lanes. Takes well under a second on a normal laptop.
    fn default() -> Self {
        Self { m_cost: 64 * 1024, t_cost: 3, p_cost: 4 }
    }
}

impl KdfParams {
    /// A damaged or tampered file must not make unlocking eat all memory or hang.
    fn check(self) -> Result<(), VaultError> {
        if self.m_cost > 2 * 1024 * 1024 || self.t_cost > 50 || self.p_cost == 0 || self.p_cost > 64 {
            return Err(VaultError::UnsafeSettings);
        }
        Ok(())
    }
}

/// No message may quote what's in the vault.
#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("this is not a ferrokey vault")]
    NotAVault,
    #[error("unsupported vault version {0}")]
    UnsupportedVersion(u8),
    #[error("the vault has unsafe key-derivation settings; it may be damaged")]
    UnsafeSettings,
    #[error("wrong master password, or the vault file is damaged")]
    WrongPassword,
    #[error("vault contents are unreadable")]
    Unreadable,
    #[error("an encryption step failed; the PC may be out of memory")]
    Crypto,
}

/// An unlocked vault. The key is wiped when this is dropped.
pub struct OpenVault {
    pub data: VaultData,
    key: Key,
    salt: [u8; SALT_LEN],
    kdf: KdfParams,
}

/// Leaves out the key and the salt.
impl fmt::Debug for OpenVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenVault").field("data", &self.data).field("kdf", &self.kdf).finish_non_exhaustive()
    }
}

impl OpenVault {
    pub fn create(password: &str, kdf: KdfParams) -> Result<Self, VaultError> {
        let salt = random_bytes::<SALT_LEN>()?;
        let key = derive_key(password, &salt, kdf)?;
        Ok(Self { data: VaultData::default(), key, salt, kdf })
    }

    pub fn open(raw: &[u8], password: &str) -> Result<Self, VaultError> {
        let h = parse_header(raw)?;
        let key = derive_key(password, &h.salt, h.kdf)?;
        let data = decrypt(raw, &h.nonce, &key)?.ok_or(VaultError::WrongPassword)?;
        Ok(Self { data, key, salt: h.salt, kdf: h.kdf })
    }

    /// Read newer bytes of this vault with the key already held, skipping the slow Argon2 step.
    pub fn reopen(&self, raw: &[u8]) -> Result<Self, VaultError> {
        let h = parse_header(raw)?;
        // Another salt or settings means another key, i.e. the password was changed elsewhere.
        if h.salt != self.salt || h.kdf != self.kdf {
            return Err(VaultError::WrongPassword);
        }
        let data = decrypt(raw, &h.nonce, &self.key)?.ok_or(VaultError::WrongPassword)?;
        Ok(Self { data, key: self.key.clone(), salt: h.salt, kdf: h.kdf })
    }

    pub fn verify_password(&self, password: &str) -> Result<bool, VaultError> {
        let key = derive_key(password, &self.salt, self.kdf)?;
        // Looks at every byte, so the time taken says nothing about where they differ.
        Ok(key.iter().zip(self.key.iter()).fold(0, |diff, (a, b)| diff | (a ^ b)) == 0)
    }

    /// Encrypt with a fresh nonce.
    pub fn seal(&self) -> Result<Vec<u8>, VaultError> {
        self.seal_plain(&to_json(&self.data)?)
    }

    fn seal_plain(&self, plain: &[u8]) -> Result<Vec<u8>, VaultError> {
        let nonce = random_bytes::<NONCE_LEN>()?;
        let mut out = header(self.kdf, &self.salt, &nonce);
        let ct = cipher(&self.key)?
            .encrypt(&XNonce::from(nonce), Payload { msg: plain, aad: &out })
            .map_err(|_| VaultError::Crypto)?;
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// New salt and key. The old key is kept (the last 3) so older phone copies can still be read.
    /// Nothing is saved; seal afterwards.
    pub fn change_password(&mut self, new: &str) -> Result<(), VaultError> {
        // Everything that can fail comes first, so a failure changes nothing.
        let salt = random_bytes::<SALT_LEN>()?;
        let key = derive_key(new, &salt, self.kdf)?;
        self.data.old_keys.push(key_to_hex(&self.key));
        let extra = self.data.old_keys.len().saturating_sub(OLD_KEYS);
        self.data.old_keys.drain(..extra);
        self.salt = salt;
        self.key = key;
        Ok(())
    }

    /// Read another copy of this vault (the phone's) with this vault's key, or with a key
    /// from before a master password change. The flag says whether it was the current key.
    /// None = no key fits.
    pub fn open_other(&self, raw: &[u8]) -> Result<Option<(VaultData, bool)>, VaultError> {
        let h = parse_header(raw)?;
        if let Some(d) = decrypt(raw, &h.nonce, &self.key)? {
            return Ok(Some((d, true)));
        }
        for old in self.data.old_keys.iter().rev() {
            if let Some(k) = key_from_hex(old)
                && let Some(d) = decrypt(raw, &h.nonce, &k)?
            {
                return Ok(Some((d, false)));
            }
        }
        Ok(None)
    }
}

struct Header {
    kdf: KdfParams,
    salt: [u8; SALT_LEN],
    nonce: [u8; NONCE_LEN],
}

fn header(kdf: KdfParams, salt: &[u8; SALT_LEN], nonce: &[u8; NONCE_LEN]) -> Vec<u8> {
    let mut h = Vec::with_capacity(HEADER_LEN);
    h.extend_from_slice(MAGIC);
    h.push(VERSION);
    h.extend_from_slice(&kdf.m_cost.to_le_bytes());
    h.extend_from_slice(&kdf.t_cost.to_le_bytes());
    h.extend_from_slice(&kdf.p_cost.to_le_bytes());
    h.extend_from_slice(salt);
    h.extend_from_slice(nonce);
    h
}

fn parse_header(raw: &[u8]) -> Result<Header, VaultError> {
    if raw.len() < HEADER_LEN + TAG_LEN || &raw[..4] != MAGIC {
        return Err(VaultError::NotAVault);
    }
    if raw[4] != VERSION {
        return Err(VaultError::UnsupportedVersion(raw[4]));
    }
    let u32_at = |i: usize| u32::from_le_bytes(raw[i..i + 4].try_into().unwrap());
    let kdf = KdfParams { m_cost: u32_at(5), t_cost: u32_at(9), p_cost: u32_at(13) };
    kdf.check()?;
    let salt = raw[17..17 + SALT_LEN].try_into().unwrap();
    let nonce = raw[33..33 + NONCE_LEN].try_into().unwrap();
    Ok(Header { kdf, salt, nonce })
}

fn random_bytes<const N: usize>() -> Result<[u8; N], VaultError> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|_| VaultError::Crypto)?;
    Ok(buf)
}

fn derive_key(password: &str, salt: &[u8], kdf: KdfParams) -> Result<Key, VaultError> {
    kdf.check()?;
    let params = Params::new(kdf.m_cost, kdf.t_cost, kdf.p_cost, Some(32)).map_err(|_| VaultError::UnsafeSettings)?;
    // The last blocks of the working memory lead to the key, so it's ours to wipe.
    // Reserved first: too little memory must be an error, not an abort.
    let count = params.block_count();
    let mut blocks = Zeroizing::new(Vec::new());
    blocks.try_reserve_exact(count).map_err(|_| VaultError::Crypto)?;
    blocks.resize(count, Block::default());
    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into_with_memory(password.as_bytes(), salt, key.as_mut(), blocks.as_mut_slice())
        .map_err(|_| VaultError::Crypto)?;
    Ok(key)
}

fn cipher(key: &Key) -> Result<XChaCha20Poly1305, VaultError> {
    XChaCha20Poly1305::new_from_slice(key.as_ref()).map_err(|_| VaultError::Crypto)
}

/// None = the key doesn't fit (or the file was tampered with).
fn decrypt(raw: &[u8], nonce: &[u8; NONCE_LEN], key: &Key) -> Result<Option<VaultData>, VaultError> {
    let payload = Payload { msg: &raw[HEADER_LEN..], aad: &raw[..HEADER_LEN] };
    let Ok(plain) = cipher(key)?.decrypt(&XNonce::from(*nonce), payload) else {
        return Ok(None);
    };
    let plain = Zeroizing::new(plain);
    // serde's error can quote the contents, so it's dropped.
    serde_json::from_slice(&plain).map(Some).map_err(|_| VaultError::Unreadable)
}

/// The vault as JSON, in a buffer sized up front: one that grew would leave unwiped copies behind.
fn to_json(data: &VaultData) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    struct Length(usize);
    impl io::Write for Length {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut len = Length(0);
    serde_json::to_writer(&mut len, data).map_err(|_| VaultError::Unreadable)?;
    let mut out = Zeroizing::new(Vec::with_capacity(len.0));
    serde_json::to_writer(&mut *out, data).map_err(|_| VaultError::Unreadable)?;
    Ok(out)
}

fn key_to_hex(key: &Key) -> Zeroizing<String> {
    let mut hex = Zeroizing::new(String::with_capacity(64));
    for b in key.iter() {
        // Writing to a String can't fail.
        let _ = write!(*hex, "{b:02x}");
    }
    hex
}

fn key_from_hex(s: &str) -> Option<Key> {
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut out = Zeroizing::new([0u8; 32]);
    for i in 0..32 {
        out[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> OpenVault {
        OpenVault::create("pw", KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 }).unwrap()
    }

    #[test]
    fn bad_json_is_unreadable_and_not_quoted() {
        let v = vault();
        for plain in [r#"{"entries":"zebra"}"#, r#"{"entries":[{"id":"zebra"}]}"#, "zebra"] {
            let raw = v.seal_plain(plain.as_bytes()).unwrap();
            let errors = [
                OpenVault::open(&raw, "pw").unwrap_err(),
                v.reopen(&raw).unwrap_err(),
                v.open_other(&raw).unwrap_err(),
            ];
            for e in errors {
                assert!(matches!(e, VaultError::Unreadable), "{e:?}");
                assert!(!format!("{e} {e:?}").contains("zebra"));
            }
        }
    }

    #[test]
    fn a_failed_password_change_changes_nothing() {
        let mut v = vault();
        let raw = v.seal().unwrap();
        v.kdf.t_cost = 0; // argon2 refuses this, so deriving the new key fails
        assert!(v.change_password("new").is_err());
        v.kdf.t_cost = 1;
        assert!(v.data.old_keys.is_empty());
        assert!(v.reopen(&raw).is_ok());
        assert!(v.verify_password("pw").unwrap());
    }

    #[test]
    fn json_buffer_never_grows() {
        let mut v = vault();
        v.data.entries.push(crate::entry::Entry::new("A \"quoted\" 🔑\n", 1));
        let json = to_json(&v.data).unwrap();
        assert_eq!(json.len(), json.capacity());
        assert_eq!(*json, serde_json::to_vec(&v.data).unwrap());
    }
}
