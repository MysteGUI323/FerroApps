//! Non-secret app settings, stored next to the vault as config.json.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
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
}

impl Default for Config {
    fn default() -> Self {
        Self { hotkey: "ctrl+alt+a".into(), lock_minutes: 15, clipboard_clear_secs: 20, vault_path: None, browser_tokens: Vec::new(), phone_sync: true }
    }
}

/// %APPDATA%\\ferrokey on Windows: the vault, settings and sync state live here.
/// Debug builds can be pointed elsewhere, so testing never touches your real vault.
pub fn data_dir() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(d) = std::env::var_os("FERROKEY_TEST_DIR") {
        return Some(PathBuf::from(d));
    }
    dirs::data_dir().map(|d| d.join("ferrokey"))
}

fn path() -> Option<PathBuf> {
    data_dir().map(|d| d.join("config.json"))
}

impl Config {
    pub fn load() -> Self {
        path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let p = path().ok_or_else(|| anyhow::anyhow!("no app data folder"))?;
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(p, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    pub fn vault_path(&self) -> anyhow::Result<PathBuf> {
        match &self.vault_path {
            Some(p) => Ok(p.clone()),
            None => crate::vault::default_path(),
        }
    }
}
