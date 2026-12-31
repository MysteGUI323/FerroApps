//! The names and folders this version of Ferrokey goes by.
//!
//! A trial build has its own, so it can run beside the real Ferrokey and never opens the real vault.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use sha2::{Digest, Sha256};

pub const TRIAL: bool = cfg!(feature = "trial");

const REAL_APP: &str = "ferrokey";
const APP: &str = if TRIAL { "ferrokey-trial" } else { REAL_APP };

/// The vault and the settings live here: `%APPDATA%\ferrokey-trial`, or `%APPDATA%\ferrokey` for the real version.
/// Debug builds can be pointed elsewhere with FERROKEY_TEST_DIR, so testing never touches either.
pub fn data_dir() -> Option<PathBuf> {
    data_dir_from(test_dir(), dirs::data_dir())
}

/// The real Ferrokey's folder, which a trial build must stay out of.
pub(crate) fn real_dir() -> Option<PathBuf> {
    #[cfg(all(test, feature = "trial"))]
    if let Some(pretended) = REAL_DIR.with_borrow(Clone::clone) {
        return Some(pretended);
    }
    dirs::data_dir().map(|d| d.join(REAL_APP))
}

#[cfg(all(test, feature = "trial"))]
thread_local!(static REAL_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) });

/// For this test only, so none has to go near the actual one.
#[cfg(all(test, feature = "trial"))]
pub(crate) fn pretend_real_dir(dir: &std::path::Path) {
    REAL_DIR.set(Some(dir.into()));
}

/// Without the leading `\\.\pipe\`.
pub fn pipe_name() -> String {
    name(APP, &user(), test_dir().as_deref())
}

/// Held by the tray program, so only one runs.
pub fn mutex_name() -> String {
    name(&format!("{APP}-instance"), &user(), test_dir().as_deref())
}

fn test_dir() -> Option<OsString> {
    if cfg!(debug_assertions) { std::env::var_os("FERROKEY_TEST_DIR") } else { None }
}

fn user() -> String {
    std::env::var("USERNAME").unwrap_or_default()
}

fn data_dir_from(test_dir: Option<OsString>, roaming: Option<PathBuf>) -> Option<PathBuf> {
    test_dir.map(PathBuf::from).or_else(|| roaming.map(|d| d.join(APP)))
}

/// Every test folder gets names of its own, so tests don't talk to each other or to a running tray.
fn name(base: &str, user: &str, test_dir: Option<&OsStr>) -> String {
    let plain: String = user.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    let mut name = format!("{base}-{plain}");
    // Without it, everyone whose name has no plain letters at all would share one pipe.
    if plain != user {
        name = format!("{name}-{}", short_hash(user.to_lowercase().as_bytes()));
    }
    if let Some(dir) = test_dir {
        name = format!("{name}-{}", short_hash(dir.as_encoded_bytes()));
    }
    name
}

fn short_hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)[..8].iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(feature = "trial")]
    fn trial_never_uses_the_real_folder() {
        let roaming = PathBuf::from(r"C:\Users\me\AppData\Roaming");
        assert_eq!(data_dir_from(None, Some(roaming.clone())), Some(roaming.join("ferrokey-trial")));
        assert!(pipe_name().starts_with("ferrokey-trial-"));
        assert!(mutex_name().starts_with("ferrokey-trial-"));
        // Unless this very run is pointed at a test folder, the public function says the same.
        if test_dir().is_none() {
            assert!(data_dir().unwrap().ends_with("ferrokey-trial"));
        }
    }

    #[test]
    #[cfg(not(feature = "trial"))]
    fn the_real_version_keeps_the_old_folder() {
        let roaming = PathBuf::from(r"C:\Users\me\AppData\Roaming");
        assert_eq!(data_dir_from(None, Some(roaming.clone())), Some(roaming.join("ferrokey")));
        assert!(!pipe_name().contains("trial") && !mutex_name().contains("trial"));
    }

    #[test]
    fn a_test_folder_wins_and_gets_its_own_names() {
        let (a, b) = (OsStr::new(r"C:\Temp\a"), OsStr::new(r"C:\Temp\b"));
        assert_eq!(data_dir_from(Some(a.into()), Some("C:\\x".into())), Some(PathBuf::from(a)));
        assert_eq!(data_dir_from(None, None), None);

        let plain = name(APP, "me", None);
        assert_eq!(plain, format!("{APP}-me"));
        let (with_a, with_b) = (name(APP, "me", Some(a)), name(APP, "me", Some(b)));
        assert!(with_a.starts_with(&format!("{plain}-")) && with_b.starts_with(&format!("{plain}-")));
        assert_ne!(with_a, with_b);
        // The tray and the command line each work it out for themselves.
        assert_eq!(with_a, name(APP, "me", Some(a)));
    }

    #[test]
    fn names_are_plain_and_differ() {
        assert_eq!(name(APP, "Bob_1-2", None), format!("{APP}-Bob_1-2"));
        // Two people whose names lose the same letters must not end up with the same pipe.
        let mut all: Vec<_> = ["Иван", "Олег", "Zoë", "Zoé", "Zo", "", "John Smith", "JohnSmith"]
            .map(|user| name(APP, user, None))
            .into();
        assert!(all.iter().all(|n| n.is_ascii() && !n.contains(' ')), "{all:?}");
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 8, "{all:?}");
        // Windows user names ignore case.
        assert_eq!(name(APP, "Иван", None), name(APP, "иван", None));
        for n in [pipe_name(), mutex_name()] {
            assert!(n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'), "{n}");
        }
        assert_ne!(pipe_name(), mutex_name());
    }
}
