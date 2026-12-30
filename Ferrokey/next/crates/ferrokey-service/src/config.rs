//! Non-secret settings, stored next to the vault as config.json.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{fmt, fs, io};

use ferrokey_core::entry::Extra;
use serde::{Deserialize, Serialize};

use crate::identity;
use crate::store::{Temp, naming};

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub hotkey: String,
    pub lock_minutes: u64,
    /// Seconds before a copied password is wiped from the clipboard (0 = never).
    pub clipboard_clear_secs: u64,
    /// None = default location.
    pub vault_path: Option<PathBuf>,
    /// SHA-256 hashes of the tokens of paired browser extensions.
    pub browser_tokens: Vec<String>,
    /// Sync with the phone app whenever the phone is plugged in.
    pub phone_sync: bool,
    #[serde(flatten)]
    pub extra: Extra,
    #[serde(skip)]
    unread: Unread,
}

/// Set when config.json was there but couldn't be read. It may be fine again by the time we save, so
/// it's put aside even then. Copies share this: once it's aside, none of them may do it again.
#[derive(Clone, Default)]
struct Unread(Arc<AtomicBool>);

/// Not a setting, so it doesn't make two configs differ.
impl PartialEq for Unread {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: if identity::TRIAL { "ctrl+alt+shift+a" } else { "ctrl+alt+a" }.into(),
            lock_minutes: 15,
            clipboard_clear_secs: 20,
            vault_path: None,
            browser_tokens: Vec::new(),
            // The phone has only one vault: the real one.
            phone_sync: !identity::TRIAL,
            extra: Extra::default(),
            unread: Unread::default(),
        }
    }
}

/// Leaves out the browser tokens and `extra`, which may hold secrets.
impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("hotkey", &self.hotkey)
            .field("lock_minutes", &self.lock_minutes)
            .field("clipboard_clear_secs", &self.clipboard_clear_secs)
            .field("vault_path", &self.vault_path)
            .field("phone_sync", &self.phone_sync)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum VaultPathError {
    #[error("the trial version never opens the real Ferrokey's folder, and {0} is in it; use a copy elsewhere")]
    Real(PathBuf),
    #[error("can't tell where {0} leads: {1}")]
    Unknown(PathBuf, io::Error),
}

impl Config {
    /// Defaults if there's no file, or none that can be read. `save` puts such a file aside first.
    pub fn load(dir: &Path) -> Self {
        match read(&dir.join("config.json")) {
            Ok(found) => found.unwrap_or_default(),
            Err(_) => Self { unread: Unread(Arc::new(true.into())), ..Self::default() },
        }
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let path = dir.join("config.json");
        let json = serde_json::to_vec_pretty(self)?;
        fs::create_dir_all(dir).map_err(naming(dir))?;
        let new = Temp::write(path.with_extension("tmp"), &json)?;
        // Checked again, because it may have been damaged since it was loaded.
        let put_aside = self.unread.0.load(Ordering::Relaxed) || read(&path).is_err();
        let aside = dir.join("config.json.damaged");
        if put_aside {
            match fs::rename(&path, &aside) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(naming(&path)(e)),
                _ => self.unread.0.store(false, Ordering::Relaxed),
            }
        }
        new.replace(&path)
    }

    /// The vault file: the configured one, or `vault.fkv` in `dir`.
    /// A trial build refuses anything in the real Ferrokey's folder.
    pub fn vault_path(&self, dir: &Path) -> Result<PathBuf, VaultPathError> {
        let path = self.vault_path.clone().unwrap_or_else(|| dir.join("vault.fkv"));
        if identity::TRIAL {
            let no_folder = || VaultPathError::Unknown(path.clone(), io::Error::other("no app data folder"));
            refuse_inside(&path, &identity::real_dir().ok_or_else(no_folder)?)?;
        }
        Ok(path)
    }
}

/// None = there's no file.
fn read(path: &Path) -> io::Result<Option<Config>> {
    match fs::read(path) {
        Ok(raw) => Ok(Some(serde_json::from_slice(&raw)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// An error if `path` is in the folder `real`, or if that can't be told.
fn refuse_inside(path: &Path, real: &Path) -> Result<(), VaultPathError> {
    let plain = |p: &Path| match resolve(p) {
        Ok(p) => Ok(PathBuf::from(p.to_string_lossy().to_lowercase())),
        Err(e) => Err(VaultPathError::Unknown(p.into(), e)),
    };
    if plain(path)?.starts_with(plain(real)?) { Err(VaultPathError::Real(path.into())) } else { Ok(()) }
}

/// Where a path really leads, following folder links. The last parts needn't exist yet.
fn resolve(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let mut missing = Vec::new();
    let mut at = path.as_path();
    loop {
        match at.canonicalize() {
            Ok(real) => return Ok(missing.iter().rev().fold(real, |p, name| p.join(name))),
            // Something is there after all, so it's a link that leads nowhere for now.
            Err(e) if e.kind() != io::ErrorKind::NotFound || at.symlink_metadata().is_ok() => return Err(e),
            Err(e) => match (at.parent(), at.file_name()) {
                (Some(parent), Some(name)) => {
                    missing.push(name);
                    at = parent;
                }
                _ => return Err(e),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, OpenOptions};
    use std::os::windows::fs::OpenOptionsExt;

    use serde_json::{Value, json};
    use tempfile::{TempDir, tempdir};

    use super::*;

    fn with_file(content: &str) -> TempDir {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("config.json"), content).unwrap();
        dir
    }

    fn read(dir: &TempDir, name: &str) -> String {
        fs::read_to_string(dir.path().join(name)).unwrap()
    }

    /// `link` leads to `target`, as a folder link (junction). Needs no admin rights.
    fn junction(link: &Path, target: &Path) {
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).output();
        assert!(made.unwrap().status.success());
    }

    #[test]
    fn no_file_means_defaults() {
        let dir = tempdir().unwrap();
        let c = Config::load(dir.path());
        assert_eq!(c, Config::default());
        assert_eq!((c.lock_minutes, c.clipboard_clear_secs), (15, 20));
        assert_eq!((c.vault_path, c.browser_tokens.len()), (None, 0));
        if identity::TRIAL {
            assert_eq!((c.hotkey.as_str(), c.phone_sync), ("ctrl+alt+shift+a", false));
        } else {
            assert_eq!((c.hotkey.as_str(), c.phone_sync), ("ctrl+alt+a", true));
        }
    }

    #[test]
    fn old_names_and_unknown_fields_are_kept() {
        let old = json!({"hotkey": "ctrl+b", "lock_minutes": 3, "clipboard_clear_secs": 4, "vault_path": "D:\\v.fkv",
            "browser_tokens": ["abc"], "phone_sync": true, "theme": {"dark": 1}});
        let dir = with_file(&old.to_string());
        let mut c = Config::load(dir.path());
        assert_eq!((c.hotkey.as_str(), c.lock_minutes, c.clipboard_clear_secs, c.phone_sync), ("ctrl+b", 3, 4, true));
        assert_eq!(c.vault_path.as_deref(), Some(Path::new("D:\\v.fkv")));
        c.save(dir.path()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&read(&dir, "config.json")).unwrap(), old);

        c.lock_minutes = 5;
        c.save(dir.path()).unwrap();
        assert_eq!(Config::load(dir.path()), c);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "only config.json is left");
    }

    #[test]
    fn missing_fields_get_defaults_and_the_folder_is_made() {
        let dir = with_file(r#"{"lock_minutes":3}"#);
        assert_eq!(Config::load(dir.path()), Config { lock_minutes: 3, ..Default::default() });
        let new = dir.path().join("a").join("b");
        Config::default().save(&new).unwrap();
        assert!(new.join("config.json").exists());
    }

    #[test]
    fn a_damaged_file_is_put_aside() {
        for bad in ["{\"hotkey\": \"ctrl+b\", ", r#"{"lock_minutes":"soon"}"#, ""] {
            let dir = with_file(bad);
            let mut c = Config::load(dir.path());
            assert_eq!(c, Config::default());
            assert_eq!(read(&dir, "config.json"), bad, "loading changes nothing");
            c.save(dir.path()).unwrap();
            assert_eq!(read(&dir, "config.json.damaged"), bad);
            // Later saves leave it there.
            c.lock_minutes = 5;
            c.save(dir.path()).unwrap();
            assert_eq!(read(&dir, "config.json.damaged"), bad);
            assert_eq!(Config::load(dir.path()).lock_minutes, 5);
        }
    }

    #[test]
    fn a_file_damaged_after_loading_is_put_aside_too() {
        let dir = with_file(r#"{"lock_minutes":3}"#);
        let c = Config::load(dir.path());
        fs::write(dir.path().join("config.json"), "damaged").unwrap();
        c.save(dir.path()).unwrap();
        assert_eq!(read(&dir, "config.json.damaged"), "damaged");
        assert_eq!(Config::load(dir.path()), c);
    }

    #[test]
    fn settings_that_were_unreadable_for_a_moment_are_put_aside() {
        let good = r#"{"lock_minutes":3}"#;
        let dir = with_file(good);
        let held = OpenOptions::new().read(true).share_mode(0).open(dir.path().join("config.json")).unwrap();
        let c = Config::load(dir.path());
        assert_eq!(c, Config::default());
        // Still held: nothing can be put aside, so nothing is written.
        assert!(c.save(dir.path()).is_err());
        drop(held);
        assert_eq!(read(&dir, "config.json"), good);

        let copy = c.clone();
        c.save(dir.path()).unwrap();
        assert_eq!(read(&dir, "config.json.damaged"), good);
        // Neither this one nor a copy does it again: that would replace it with our own file.
        c.save(dir.path()).unwrap();
        copy.save(dir.path()).unwrap();
        assert_eq!(read(&dir, "config.json.damaged"), good);
    }

    #[test]
    fn a_failed_save_keeps_the_old_settings() {
        let good = r#"{"lock_minutes":3}"#;
        let dir = with_file(good);
        fs::create_dir(dir.path().join("config.tmp")).unwrap();
        assert!(Config::default().save(dir.path()).is_err());
        assert_eq!(read(&dir, "config.json"), good);

        // The damaged file can't be put aside: it stays where it is.
        let dir = with_file("damaged");
        fs::create_dir(dir.path().join("config.json.damaged")).unwrap();
        fs::write(dir.path().join("config.json.damaged").join("x"), "").unwrap();
        assert!(Config::load(dir.path()).save(dir.path()).is_err());
        assert_eq!(read(&dir, "config.json"), "damaged");
        assert!(!dir.path().join("config.tmp").exists());
    }

    #[test]
    fn vault_path_is_the_setting_or_the_default() {
        let dir = tempdir().unwrap();
        let mut c = Config::default();
        assert_eq!(c.vault_path(dir.path()).unwrap(), dir.path().join("vault.fkv"));
        let other = dir.path().join("sub").join("mine.fkv");
        c.vault_path = Some(other.clone());
        assert_eq!(c.vault_path(Path::new("C:\\unused")).unwrap(), other);
    }

    /// Looks only at where the real folder is, at nothing in it.
    #[test]
    #[cfg(feature = "trial")]
    fn trial_refuses_the_real_folder() {
        let dir = tempdir().unwrap();
        let real = identity::real_dir().unwrap();
        let c = Config { vault_path: Some(real.join("made-up-name.fkv")), ..Default::default() };
        assert!(matches!(c.vault_path(dir.path()), Err(VaultPathError::Real(_))));
        // The data folder itself could be a link to the real one.
        assert!(matches!(Config::default().vault_path(&real.join("made-up")), Err(VaultPathError::Real(_))));
    }

    #[test]
    fn the_real_folder_is_recognised_in_any_form() {
        let dir = tempdir().unwrap();
        let (real, trial) = (dir.path().join("Ferrokey"), dir.path().join("ferrokey-trial"));
        let link = dir.path().join("link");
        fs::create_dir_all(real.join("sub")).unwrap();
        fs::create_dir(&trial).unwrap();
        fs::write(real.join("vault.fkv"), "").unwrap();
        junction(&link, &real);

        for inside in [
            real.join("vault.fkv"),
            real.join("not-there-yet.fkv"),
            real.join("new").join("folder").join("vault.fkv"),
            dir.path().join("fERROKEY").join("VAULT.fkv"),
            trial.join("..").join("ferrokey").join("vault.fkv"),
            link.join("vault.fkv"),
            link.join("not-there-yet.fkv"),
            link.join("sub").join("..").join("vault.fkv"),
            real.clone(),
        ] {
            assert!(matches!(refuse_inside(&inside, &real), Err(VaultPathError::Real(_))), "{}", inside.display());
        }
        for outside in [trial.join("vault.fkv"), dir.path().join("Ferrokey2").join("v.fkv"), dir.path().join("v.fkv")] {
            assert!(refuse_inside(&outside, &real).is_ok(), "{}", outside.display());
        }
        // The real folder may be a link itself, or not exist yet.
        assert!(matches!(refuse_inside(&real.join("v.fkv"), &link), Err(VaultPathError::Real(_))));
        let gone = dir.path().join("gone");
        let e = refuse_inside(&dir.path().join("GONE").join("v.fkv"), &gone).unwrap_err();
        assert!(matches!(e, VaultPathError::Real(_)) && e.to_string().contains("trial"), "{e}");
    }

    #[test]
    fn a_link_that_leads_nowhere_is_refused() {
        // It could lead to the real vault by the time the vault is opened.
        let dir = tempdir().unwrap();
        let (real, link) = (dir.path().join("ferrokey"), dir.path().join("link"));
        fs::create_dir(&real).unwrap();
        junction(&link, &real);
        fs::remove_dir(&real).unwrap();
        assert!(matches!(refuse_inside(&link.join("vault.fkv"), &real), Err(VaultPathError::Unknown(..))));
    }

    #[test]
    fn debug_shows_no_tokens_or_unknown_fields() {
        let mut c = Config { browser_tokens: vec!["zebra".into()], ..Default::default() };
        c.extra.insert("secret".into(), "giraffe".into());
        let s = format!("{c:?}");
        assert!(!s.contains("zebra") && !s.contains("giraffe") && s.contains("lock_minutes"), "{s}");
    }
}
