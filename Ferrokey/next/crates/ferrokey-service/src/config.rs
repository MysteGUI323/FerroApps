//! Non-secret settings, stored next to the vault as config.json.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{fmt, fs, io};

use ferrokey_core::entry::Extra;
use serde::{Deserialize, Serialize};

use crate::identity;
use crate::store::{Temp, naming};

const DAMAGED: &str = "config.json.damaged";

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

/// Set when config.json was there but couldn't be read, so these are only defaults. Cleared once they're
/// saved. Copies share it, or a later save by one of them would take our own new file for the unread one.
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
    #[error("the trial version never opens the real Ferrokey's folder, and {0} is in it")]
    Real(PathBuf),
    #[error(
        "the trial version only opens a vault in its own folder, and {0} isn't in {1}. Put a copy of that vault there, \
         named vault.fkv, and take \"vault_path\" out of the config.json in that folder"
    )]
    Outside(PathBuf, PathBuf),
    #[error("can't tell where {0} leads: {1}")]
    Unknown(PathBuf, io::Error),
    #[error(
        "the settings in {0} couldn't be read, so the vault may be somewhere else. Restart Ferrokey first: the file may \
         only have been in use. If that doesn't help, repair config.json (config.json.damaged, or one with a number \
         after it, may be a copy) or, to start fresh, delete the damaged files; then restart Ferrokey again"
    )]
    SettingsLost(PathBuf),
}

impl Config {
    /// Defaults if there's no file, or none that can be read. Then `vault_path` won't offer a new vault,
    /// so ask it before anything else. A trial build doesn't even look in the real Ferrokey's folder.
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("config.json");
        match refuse_real(&path).map_err(io::Error::other).and_then(|()| read(&path)) {
            Ok(found) => found.unwrap_or_default(),
            Err(_) => Self { unread: Unread(Arc::new(true.into())), ..Self::default() },
        }
    }

    /// A damaged file is first renamed to config.json.damaged, or config.json.damaged-2 and so on if that's taken.
    /// An error, and nothing written, if the file can't be read now, or if it couldn't when it was loaded but is
    /// fine after all.
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let path = dir.join("config.json");
        refuse_real(&path).map_err(io::Error::other)?;
        let json = serde_json::to_vec_pretty(self)?;
        fs::create_dir_all(dir).map_err(naming(dir))?;
        let new = Temp::write(path.with_extension("tmp"), &json)?;
        // Looked at again, because it may have changed since it was loaded.
        match read(&path) {
            Ok(Some(_)) if self.unread.0.load(Ordering::Relaxed) => {
                let e =
                    "the settings couldn't be read when Ferrokey started, so they weren't changed; restart Ferrokey";
                return Err(naming(&path)(io::Error::other(e)));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                fs::rename(&path, unused_name(dir)?).map_err(naming(&path))?
            }
            Err(e) => return Err(naming(&path)(e)),
        }
        new.replace(&path)?;
        self.unread.0.store(false, Ordering::Relaxed);
        Ok(())
    }

    /// The vault file: the configured one, or `vault.fkv` in `dir`.
    /// A trial build refuses anything outside `dir`, and `dir` itself if it's the real Ferrokey's.
    pub fn vault_path(&self, dir: &Path) -> Result<PathBuf, VaultPathError> {
        let path = self.vault_path.clone().unwrap_or_else(|| dir.join("vault.fkv"));
        refuse_real(&path)?;
        refuse_elsewhere(&path, dir)?;
        // Lost settings may have said the vault is elsewhere. Without this, a new, empty one would be offered here.
        let lost = || self.unread.0.load(Ordering::Relaxed) || !matches!(any_put_aside(dir), Ok(false));
        if self.vault_path.is_none() && !matches!(path.try_exists(), Ok(true)) && lost() {
            return Err(VaultPathError::SettingsLost(dir.into()));
        }
        Ok(path)
    }
}

/// Where to put a damaged file. An earlier one stays: it may be the only one that says where the vault is.
fn unused_name(dir: &Path) -> io::Result<PathBuf> {
    let mut path = dir.join(DAMAGED);
    for n in 2.. {
        match path.symlink_metadata() {
            Ok(_) => path = dir.join(format!("{DAMAGED}-{n}")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(naming(&path)(e)),
        }
    }
    Ok(path)
}

/// Is there a file `unused_name` gave a name to?
fn any_put_aside(dir: &Path) -> io::Result<bool> {
    let files = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        files => files?,
    };
    for file in files {
        let name = file?.file_name().to_string_lossy().to_lowercase();
        let number = name.strip_prefix(DAMAGED).map(|rest| rest.strip_prefix('-').unwrap_or(rest));
        if number.is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// None = there's no file. `InvalidData` = it can be read, but it's damaged.
fn read(path: &Path) -> io::Result<Option<Config>> {
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    // Notepad may put a byte order mark in front.
    let json = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&raw);
    serde_json::from_slice(json).map(Some).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// In a trial build, an error if `path` is in the real Ferrokey's folder.
fn refuse_real(path: &Path) -> Result<(), VaultPathError> {
    if !identity::TRIAL {
        return Ok(());
    }
    let no_folder = || VaultPathError::Unknown(path.into(), io::Error::other("no app data folder"));
    refuse_inside(path, &identity::real_dir().ok_or_else(no_folder)?)
}

/// In a trial build, an error if `path` isn't in its own folder `dir`: any other vault may be the real one.
fn refuse_elsewhere(path: &Path, dir: &Path) -> Result<(), VaultPathError> {
    if !identity::TRIAL {
        return Ok(());
    }
    let (at, own) = (plain(path)?, plain(dir)?);
    // Not the folder itself either: the backup and the temporary file would be beside it.
    if at != own && at.starts_with(own) { Ok(()) } else { Err(VaultPathError::Outside(path.into(), dir.into())) }
}

/// An error if `path` is in the folder `real`, or if that can't be told.
fn refuse_inside(path: &Path, real: &Path) -> Result<(), VaultPathError> {
    if plain(path)?.starts_with(plain(real)?) { Err(VaultPathError::Real(path.into())) } else { Ok(()) }
}

/// Where a path really leads, in a form that can be compared.
fn plain(path: &Path) -> Result<PathBuf, VaultPathError> {
    match resolve(path) {
        Ok(p) => Ok(p.to_string_lossy().to_lowercase().into()),
        Err(e) => Err(VaultPathError::Unknown(path.into(), e)),
    }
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

    fn names(dir: &TempDir) -> Vec<String> {
        let mut all: Vec<_> =
            fs::read_dir(dir.path()).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        all.sort();
        all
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
    fn a_damaged_file_put_aside_earlier_is_never_replaced() {
        // The earlier one may be the only one that says where the vault is.
        let first = r#"{"vault_path":"D:\\mine.fkv","lock_min"#;
        let dir = with_file(first);
        Config::load(dir.path()).save(dir.path()).unwrap();
        for bad in ["second", "third"] {
            fs::write(dir.path().join("config.json"), bad).unwrap();
            Config::load(dir.path()).save(dir.path()).unwrap();
        }
        let all = ["config.json", "config.json.damaged", "config.json.damaged-2", "config.json.damaged-3"];
        assert_eq!(names(&dir), all);
        assert_eq!(all[1..].iter().map(|n| read(&dir, n)).collect::<Vec<_>>(), [first, "second", "third"]);

        // Any of them still says the settings were lost, and only once all are gone is a new vault offered.
        let lost = || Config::load(dir.path()).vault_path(dir.path()).is_err();
        for name in ["config.json.damaged", "config.json.damaged-3", "config.json.damaged-2"] {
            assert!(lost(), "before deleting {name}");
            fs::remove_file(dir.path().join(name)).unwrap();
        }
        // Not one of ours.
        fs::write(dir.path().join("config.json.damaged-notes"), "").unwrap();
        assert!(!lost());
    }

    #[test]
    fn settings_that_were_unreadable_at_start_are_never_replaced() {
        let good = r#"{"lock_minutes":3}"#;
        let dir = with_file(good);
        let held = OpenOptions::new().read(true).share_mode(0).open(dir.path().join("config.json")).unwrap();
        let c = Config::load(dir.path());
        assert_eq!(c, Config::default());
        assert!(c.save(dir.path()).is_err());
        drop(held);

        // Readable by now, and nothing wrong with it.
        for c in [&c, &c.clone()] {
            let e = c.save(dir.path()).unwrap_err().to_string();
            assert!(e.contains("restart Ferrokey"), "{e}");
        }
        assert_eq!(names(&dir), ["config.json"]);
        assert_eq!(read(&dir, "config.json"), good);
        assert_eq!(Config::load(dir.path()).lock_minutes, 3);
    }

    #[test]
    fn settings_held_during_a_save_are_left_alone() {
        // They can't be looked at, so they may be fine. Moving them would be allowed here.
        const FILE_SHARE_DELETE: u32 = 4;
        let good = r#"{"lock_minutes":3}"#;
        let dir = with_file(good);
        let c = Config::load(dir.path());
        let path = dir.path().join("config.json");
        let held = OpenOptions::new().read(true).share_mode(FILE_SHARE_DELETE).open(path).unwrap();
        assert!(c.save(dir.path()).is_err());
        drop(held);
        assert_eq!((names(&dir), read(&dir, "config.json").as_str()), (vec!["config.json".into()], good));
        c.save(dir.path()).unwrap();
    }

    #[test]
    fn deleting_a_damaged_file_starts_fresh() {
        let dir = with_file("damaged");
        let c = Config::load(dir.path());
        fs::remove_file(dir.path().join("config.json")).unwrap();
        c.save(dir.path()).unwrap();
        c.save(dir.path()).unwrap();
        assert_eq!(names(&dir), ["config.json"]);
        assert!(c.vault_path(dir.path()).is_ok());
    }

    #[test]
    fn a_byte_order_mark_is_accepted() {
        // Notepad can put one in front when someone edits the file by hand.
        let dir = with_file("\u{feff}{\"lock_minutes\":3,\"vault_path\":\"D:\\\\mine.fkv\"}");
        let c = Config::load(dir.path());
        assert_eq!((c.lock_minutes, c.vault_path.as_deref()), (3, Some(Path::new("D:\\mine.fkv"))));
        c.save(dir.path()).unwrap();
        assert_eq!(names(&dir), ["config.json"]);
        assert_eq!(Config::load(dir.path()), c);
    }

    #[test]
    fn no_new_vault_is_offered_when_the_settings_were_lost() {
        let lost = |c: &Config, dir: &TempDir| match c.vault_path(dir.path()) {
            Err(e @ VaultPathError::SettingsLost(_)) => {
                let e = e.to_string();
                assert!(e.contains("config.json.damaged") && e.contains("somewhere else"), "{e}");
                // The file may be fine and have been in use for a moment, so nothing is to be deleted before that.
                assert!(e.find("Restart Ferrokey first").unwrap() < e.find("delete").unwrap(), "{e}");
                true
            }
            _ => false,
        };
        // Damaged, and no vault in the usual place: before a save, after it, and the next time Ferrokey starts.
        let dir = with_file(r#"{"vault_path":"D:\\mine.fkv","lock_min"#);
        let mut c = Config::load(dir.path());
        assert!(lost(&c, &dir));
        c.save(dir.path()).unwrap();
        assert!(lost(&c, &dir) && lost(&Config::load(dir.path()), &dir));
        // Knowing the location, or finding a vault in the usual place, settles it.
        c.vault_path = Some(dir.path().join("mine.fkv"));
        assert_eq!(c.vault_path(dir.path()).unwrap(), dir.path().join("mine.fkv"));
        fs::write(dir.path().join("vault.fkv"), "").unwrap();
        assert_eq!(Config::load(dir.path()).vault_path(dir.path()).unwrap(), dir.path().join("vault.fkv"));

        // A vault in the usual place, damaged settings not yet put aside.
        let dir = with_file("damaged");
        fs::write(dir.path().join("vault.fkv"), "").unwrap();
        assert_eq!(Config::load(dir.path()).vault_path(dir.path()).unwrap(), dir.path().join("vault.fkv"));

        // Fine, but held when Ferrokey started.
        let dir = with_file("{}");
        let held = OpenOptions::new().read(true).share_mode(0).open(dir.path().join("config.json")).unwrap();
        let c = Config::load(dir.path());
        drop(held);
        assert!(lost(&c, &dir));
        assert!(!lost(&Config::load(dir.path()), &dir));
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
        const FILE_SHARE_READ: u32 = 1; // but not renaming
        let held = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(dir.path().join("config.json"));
        assert!(Config::load(dir.path()).save(dir.path()).is_err());
        drop(held.unwrap());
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
        assert_eq!(c.vault_path(dir.path()).unwrap(), other);
        if !identity::TRIAL {
            assert_eq!(c.vault_path(Path::new("C:\\unused")).unwrap(), other);
        }
    }

    #[test]
    #[cfg(feature = "trial")]
    fn trial_only_opens_a_vault_in_its_own_folder() {
        let dir = tempdir().unwrap();
        let (own, elsewhere) = (dir.path().join("ferrokey-trial"), dir.path().join("elsewhere"));
        for folder in [&own, &elsewhere] {
            fs::create_dir(folder).unwrap();
        }
        fs::write(elsewhere.join("vault.fkv"), "").unwrap();
        junction(&own.join("out"), &elsewhere);
        junction(&elsewhere.join("in"), &own);
        let ask = |path: PathBuf| Config { vault_path: Some(path), ..Default::default() }.vault_path(&own);

        for outside in [
            elsewhere.join("vault.fkv"),
            elsewhere.join("new").join("vault.fkv"),
            dir.path().join("ferrokey-trial2").join("vault.fkv"),
            own.join("..").join("elsewhere").join("vault.fkv"),
            own.join("out").join("vault.fkv"),
            // Its backup would be beside the folder, not in it.
            own.clone(),
        ] {
            let e = ask(outside.clone()).unwrap_err().to_string();
            assert!(e.contains("only opens a vault in its own folder"), "{}: {e}", outside.display());
        }
        for inside in [
            own.join("vault.fkv"),
            own.join("sub").join("mine.fkv"),
            dir.path().join("FERROKEY-trial").join("v.fkv"),
            elsewhere.join("in").join("vault.fkv"),
        ] {
            assert_eq!(ask(inside.clone()).unwrap(), inside);
        }
        // The folder needn't exist yet.
        let new = dir.path().join("new");
        assert!(Config::default().vault_path(&new).is_ok());
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 2);
    }

    #[test]
    #[cfg(feature = "trial")]
    fn trial_stays_out_of_the_real_folder() {
        let dir = tempdir().unwrap();
        let (real, link) = (dir.path().join("ferrokey"), dir.path().join("link"));
        fs::create_dir(&real).unwrap();
        junction(&link, &real);
        identity::pretend_real_dir(&real);
        let good = r#"{"lock_minutes":3}"#;
        fs::write(real.join("config.json"), good).unwrap();
        fs::write(real.join("vault.fkv"), "").unwrap();

        // The vault setting points there.
        let c = Config { vault_path: Some(real.join("vault.fkv")), ..Default::default() };
        assert!(matches!(c.vault_path(&dir.path().join("ferrokey-trial")), Err(VaultPathError::Real(_))));

        // The data folder itself is the real one, or a link to it.
        for data in [&real, &link] {
            let c = Config::load(data);
            assert_eq!(c, Config::default(), "the real settings aren't read");
            assert!(matches!(c.vault_path(data), Err(VaultPathError::Real(_))));
            for c in [c, Config::default()] {
                let e = c.save(data).unwrap_err().to_string();
                assert!(e.contains("trial"), "{e}");
            }
            assert!(Config::default().save(&data.join("new")).is_err());
        }
        assert_eq!(fs::read_to_string(real.join("config.json")).unwrap(), good);
        assert_eq!(fs::read_dir(&real).unwrap().count(), 2);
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
