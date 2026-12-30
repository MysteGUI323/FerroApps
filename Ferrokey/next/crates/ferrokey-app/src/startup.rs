//! What the user is told: when starting goes wrong, and by the tray icon.

use std::fmt::Display;
use std::path::PathBuf;

use ferrokey_service::config::VaultPathError;
use ferrokey_service::identity;

pub const NAME: &str = if identity::TRIAL { "ferrokey trial" } else { "ferrokey" };

pub fn tooltip(unlocked: bool) -> String {
    format!("{NAME} ({})", if unlocked { "unlocked" } else { "locked" })
}

/// What to show before carrying on, if anything. An error is to be shown too, but then Ferrokey can't run.
pub fn warning(vault_path: Result<PathBuf, VaultPathError>) -> Result<Option<String>, String> {
    match vault_path {
        Ok(_) => Ok(None),
        // The service tells its clients as well, and the user may only need to restart it.
        Err(e @ VaultPathError::SettingsLost(_)) => Ok(Some(format!("Ferrokey is running, but {e}."))),
        Err(e @ (VaultPathError::Real(_) | VaultPathError::Outside(..) | VaultPathError::Unknown(..))) => {
            Err(cannot_start(e))
        }
    }
}

pub fn cannot_start(why: impl Display) -> String {
    format!("Ferrokey can't start: {why}.")
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    #[test]
    fn the_tooltip_says_which_ferrokey_and_its_state() {
        let expected = if cfg!(feature = "trial") {
            ["ferrokey trial (locked)", "ferrokey trial (unlocked)"]
        } else {
            ["ferrokey (locked)", "ferrokey (unlocked)"]
        };
        assert_eq!([false, true].map(tooltip), expected);
        assert!(expected[0].starts_with(NAME));
    }

    #[test]
    fn a_vault_it_must_not_or_cannot_open_ends_it() {
        let path = PathBuf::from(r"C:\x\vault.fkv");
        assert_eq!(warning(Ok(path.clone())), Ok(None));
        for e in [
            VaultPathError::Real(path.clone()),
            VaultPathError::Outside(path.clone(), r"C:\y".into()),
            VaultPathError::Unknown(path, io::Error::other("no such drive")),
        ] {
            let message = e.to_string();
            let shown = warning(Err(e)).unwrap_err();
            assert!(shown.contains(&message) && shown.contains("can't start"), "{shown}");
        }
    }

    #[test]
    fn lost_settings_are_shown_but_it_runs() {
        let e = VaultPathError::SettingsLost(r"C:\x".into());
        let message = e.to_string();
        let shown = warning(Err(e)).unwrap().unwrap();
        assert!(shown.contains(&message) && !shown.contains("can't start"), "{shown}");
    }
}
