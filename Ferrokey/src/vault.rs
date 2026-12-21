//! Encrypted vault file.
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

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::entry::{Entry, now_secs};

const MAGIC: &[u8; 4] = b"FKV1";
const VERSION: u8 = 1;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
/// How many earlier keys to keep for phones that haven't synced since.
const OLD_KEYS: usize = 3;
const HEADER_LEN: usize = 4 + 1 + 12 + SALT_LEN + NONCE_LEN;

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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VaultData {
    pub entries: Vec<Entry>,
    /// Deleted logins, so phone sync deletes them on the other side instead of bringing them back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted: Vec<Deleted>,
    /// Keys of earlier master passwords (hex), newest last. Lets phone sync still read a
    /// phone copy saved before the password change. Only readable with the current password.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    old_keys: Vec<Zeroizing<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Deleted {
    pub id: Uuid,
    pub time: i64,
}

impl VaultData {
    /// Delete a login. Always use this, not `entries.remove`, so the phone hears about it.
    pub fn remove(&mut self, id: Uuid) {
        let Some(i) = self.entries.iter().position(|e| e.id == id) else { return };
        let time = now_secs().max(self.entries[i].modified);
        self.entries.remove(i);
        self.deleted.push(Deleted { id, time });
    }

    /// Same logins and deletions, in any order.
    pub fn same_contents(&self, other: &Self) -> bool {
        self.entries.len() == other.entries.len()
            && self.deleted.len() == other.deleted.len()
            && self.entries.iter().all(|e| other.entries.iter().any(|o| o.id == e.id && o == e))
            && self.deleted.iter().all(|d| other.deleted.contains(d))
            && self.old_keys == other.old_keys
    }
}

/// %APPDATA%\\ferrokey\\vault.fkv on Windows.
pub fn default_path() -> Result<PathBuf> {
    let base = crate::config::data_dir().context("can't find your app data folder; pass --vault")?;
    Ok(base.join("vault.fkv"))
}

pub struct Vault {
    pub data: VaultData,
    path: PathBuf,
    key: Zeroizing<[u8; 32]>,
    salt: [u8; SALT_LEN],
    kdf: KdfParams,
}

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|e| anyhow!("OS random generator failed: {e}"))?;
    Ok(buf)
}

fn derive_key(password: &str, salt: &[u8], kdf: KdfParams) -> Result<Zeroizing<[u8; 32]>> {
    let params = Params::new(kdf.m_cost, kdf.t_cost, kdf.p_cost, Some(32))
        .map_err(|e| anyhow!("bad argon2 params: {e}"))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = Zeroizing::new([0u8; 32]);
    argon
        .hash_password_into(password.as_bytes(), salt, key.as_mut())
        .map_err(|e| anyhow!("key derivation failed: {e}"))?;
    Ok(key)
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

type Header = (KdfParams, [u8; SALT_LEN], [u8; NONCE_LEN]);

fn parse_header(raw: &[u8], name: &str) -> Result<Header> {
    if raw.len() < HEADER_LEN + 16 || &raw[..4] != MAGIC {
        bail!("{name} is not a ferrokey vault");
    }
    if raw[4] != VERSION {
        bail!("unsupported vault version {}", raw[4]);
    }
    let u32_at = |i: usize| u32::from_le_bytes(raw[i..i + 4].try_into().unwrap());
    let kdf = KdfParams { m_cost: u32_at(5), t_cost: u32_at(9), p_cost: u32_at(13) };
    // A damaged or tampered file must not make unlocking eat all memory or hang.
    if kdf.m_cost > 2 * 1024 * 1024 || kdf.t_cost > 50 || kdf.p_cost == 0 || kdf.p_cost > 64 {
        bail!("{name} has unsafe key-derivation settings; it may be damaged");
    }
    let salt: [u8; SALT_LEN] = raw[17..17 + SALT_LEN].try_into().unwrap();
    let nonce: [u8; NONCE_LEN] = raw[33..33 + NONCE_LEN].try_into().unwrap();
    Ok((kdf, salt, nonce))
}

/// None = the key doesn't fit (or the file was tampered with).
fn decrypt(raw: &[u8], nonce: &[u8; NONCE_LEN], key: &[u8; 32]) -> Result<Option<VaultData>> {
    let cipher = XChaCha20Poly1305::new_from_slice(key).map_err(|_| anyhow!("invalid key length"))?;
    let nonce = XNonce::try_from(&nonce[..]).map_err(|_| anyhow!("bad nonce"))?;
    let Ok(plain) = cipher.decrypt(&nonce, Payload { msg: &raw[HEADER_LEN..], aad: &raw[..HEADER_LEN] }) else {
        return Ok(None);
    };
    let plain = Zeroizing::new(plain);
    Ok(Some(serde_json::from_slice(&plain).context("vault contents are unreadable")?))
}

fn key_from_hex(s: &str) -> Option<Zeroizing<[u8; 32]>> {
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut out = Zeroizing::new([0u8; 32]);
    for i in 0..32 {
        out[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

impl Vault {
    pub fn create(path: &Path, password: &str) -> Result<Self> {
        Self::create_with(path, password, KdfParams::default())
    }

    pub fn create_with(path: &Path, password: &str, kdf: KdfParams) -> Result<Self> {
        if path.exists() {
            bail!("a vault already exists at {}", path.display());
        }
        let salt = random_bytes::<SALT_LEN>()?;
        let key = derive_key(password, &salt, kdf)?;
        let v = Self { data: VaultData::default(), path: path.to_path_buf(), key, salt, kdf };
        v.save()?;
        Ok(v)
    }

    pub fn open(path: &Path, password: &str) -> Result<Self> {
        let (raw, kdf, salt, _) = Self::read_raw(path)?;
        drop(raw);
        let key = derive_key(password, &salt, kdf)?;
        Self::open_with_key(path, key)
    }

    /// Open with an already-derived key (skips the slow Argon2 step).
    /// Used to hand an unlocked vault between ferrokey's own processes.
    pub fn open_with_key(path: &Path, key: Zeroizing<[u8; 32]>) -> Result<Self> {
        let (raw, kdf, salt, nonce) = Self::read_raw(path)?;
        let data = decrypt(&raw, &nonce, &key)?.context("wrong master password, or the vault file is corrupted")?;
        Ok(Self { data, path: path.to_path_buf(), key, salt, kdf })
    }

    /// The derived key. Treat like the master password.
    pub fn key(&self) -> Zeroizing<[u8; 32]> {
        self.key.clone()
    }

    /// Read another copy of this vault (the phone's) with this vault's key, or with a key
    /// from before a master password change. The flag says whether it was the current key.
    /// None = no key fits.
    pub fn open_other(&self, raw: &[u8]) -> Result<Option<(VaultData, bool)>> {
        let (_, _, nonce) = parse_header(raw, "the phone's file")?;
        if let Some(d) = decrypt(raw, &nonce, &self.key)? {
            return Ok(Some((d, true)));
        }
        for old in self.data.old_keys.iter().rev() {
            if let Some(k) = key_from_hex(old)
                && let Some(d) = decrypt(raw, &nonce, &k)?
            {
                return Ok(Some((d, false)));
            }
        }
        Ok(None)
    }

    fn read_raw(path: &Path) -> Result<(Vec<u8>, KdfParams, [u8; SALT_LEN], [u8; NONCE_LEN])> {
        let raw = fs::read(path).with_context(|| {
            format!("no vault at {} (run `ferrokey init` first)", path.display())
        })?;
        let (kdf, salt, nonce) = parse_header(&raw, &path.display().to_string())?;
        Ok((raw, kdf, salt, nonce))
    }

    /// Encrypt with a fresh nonce and write atomically (temp file + rename),
    /// keeping the previous version as `<name>.bak`.
    pub fn save(&self) -> Result<()> {
        let nonce = random_bytes::<NONCE_LEN>()?;
        let head = header(self.kdf, &self.salt, &nonce);
        let plain = Zeroizing::new(serde_json::to_vec(&self.data)?);
        let cipher = XChaCha20Poly1305::new_from_slice(self.key.as_ref())
            .map_err(|_| anyhow!("invalid key length"))?;
        let nonce_arr = XNonce::try_from(&nonce[..]).map_err(|_| anyhow!("bad nonce"))?;
        let ct = cipher
            .encrypt(&nonce_arr, Payload { msg: &plain, aad: &head })
            .map_err(|_| anyhow!("encryption failed"))?;

        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("tmp");
        let mut out = head;
        out.extend_from_slice(&ct);
        fs::write(&tmp, &out).with_context(|| format!("writing {}", tmp.display()))?;
        if self.path.exists() {
            let _ = fs::copy(&self.path, self.path.with_extension("bak"));
        }
        fs::rename(&tmp, &self.path).with_context(|| format!("replacing {}", self.path.display()))?;
        Ok(())
    }

    pub fn change_password(&mut self, new_password: &str) -> Result<()> {
        let salt = random_bytes::<SALT_LEN>()?;
        let key = derive_key(new_password, &salt, self.kdf)?;
        self.data.old_keys.push(Zeroizing::new(self.key.iter().map(|b| format!("{b:02x}")).collect()));
        let extra = self.data.old_keys.len().saturating_sub(OLD_KEYS);
        self.data.old_keys.drain(..extra);
        self.salt = salt;
        self.key = key;
        self.save()?;
        // The .bak still opens with the OLD password; remove it so the old one stops working.
        let _ = fs::remove_file(self.path.with_extension("bak"));
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Find one entry by id prefix or exact title (case-insensitive).
    pub fn find(&self, needle: &str) -> Result<usize> {
        let n = needle.to_lowercase();
        let hits: Vec<usize> = self
            .data
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.id.simple().to_string().starts_with(&n) || e.title.to_lowercase() == n)
            .map(|(i, _)| i)
            .collect();
        match hits.len() {
            1 => Ok(hits[0]),
            0 => bail!("no entry matches '{needle}' (use `ferrokey list` to see ids)"),
            _ => {
                let names: Vec<String> = hits
                    .iter()
                    .map(|&i| {
                        let e = &self.data.entries[i];
                        format!("  {}  {} ({})", e.short_id(), e.title, e.login_name())
                    })
                    .collect();
                bail!("'{needle}' matches several entries, use the id instead:\n{}", names.join("\n"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fast() -> KdfParams {
        KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 }
    }

    #[test]
    fn roundtrip_and_wrong_password() {
        let dir = std::env::temp_dir().join(format!("fk-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("v.fkv");
        let mut v = Vault::create_with(&path, "hunter2", fast()).unwrap();
        let mut e = Entry::new("Discord");
        e.password = "s3cret".into();
        v.data.entries.push(e);
        v.save().unwrap();

        let v2 = Vault::open(&path, "hunter2").unwrap();
        assert_eq!(v2.data.entries[0].password, "s3cret");
        let v3 = Vault::open_with_key(&path, v2.key()).unwrap();
        assert_eq!(v3.data.entries[0].password, "s3cret");
        assert!(Vault::open_with_key(&path, Zeroizing::new([7u8; 32])).is_err());
        assert!(Vault::open(&path, "wrong").is_err());

        // Absurd KDF settings are refused before any work is done.
        let mut huge = fs::read(&path).unwrap();
        huge[5..9].copy_from_slice(&u32::MAX.to_le_bytes());
        fs::write(dir.join("huge.fkv"), huge).unwrap();
        assert!(Vault::open(&dir.join("huge.fkv"), "hunter2").err().unwrap().to_string().contains("unsafe"));

        // Tampering with the KDF params in the header must be detected.
        let mut raw = fs::read(&path).unwrap();
        raw[9] ^= 1;
        fs::write(&path, raw).unwrap();
        assert!(Vault::open(&path, "hunter2").is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn change_password_works() {
        let dir = std::env::temp_dir().join(format!("fk-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("v.fkv");
        let mut v = Vault::create_with(&path, "old", fast()).unwrap();
        v.save().unwrap();
        v.change_password("new").unwrap();
        assert!(Vault::open(&path, "old").is_err());
        assert!(Vault::open(&path, "new").is_ok());
        assert!(!path.with_extension("bak").exists());
        let _ = fs::remove_dir_all(dir);
    }
}
