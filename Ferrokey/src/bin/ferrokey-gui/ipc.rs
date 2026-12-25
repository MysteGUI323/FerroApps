//! Messages between the background process (tray) and the window process.
//! They travel over the window process's stdin/stdout: anonymous pipes that only
//! these two processes hold, so no other program can read the vault key.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use ferrokey::matcher::WindowInfo;
use ferrokey::sync::Report;
use ferrokey::window::ActiveWindow;
use uuid::Uuid;

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct PhoneStatus {
    pub text: String,
    pub error: bool,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Target {
    pub title: String,
    pub exe_path: String,
    pub handle: i64,
}

impl From<&ActiveWindow> for Target {
    fn from(w: &ActiveWindow) -> Self {
        Self { title: w.info.title.clone(), exe_path: w.info.exe_path.clone(), handle: w.handle as i64 }
    }
}

impl From<Target> for ActiveWindow {
    fn from(t: Target) -> Self {
        ActiveWindow { info: WindowInfo { title: t.title, exe_path: t.exe_path }, handle: t.handle as isize }
    }
}

/// Background -> window
#[derive(Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum ToWindow {
    Init {
        /// Hex vault key when unlocked.
        key: Option<String>,
        pending: Option<Target>,
        hotkey_status: Result<String, String>,
        has_tray: bool,
        /// Missing when an older version is still running in the tray during an update.
        #[serde(default)]
        phone: PhoneStatus,
    },
    Hotkey(Target),
    Open,
    Lock,
    Quit,
    /// A login to save, coming from the browser extension.
    /// `id` is for the new entry, if one is added.
    SaveLogin { url: String, username: String, password: String, id: Uuid },
    /// Take back a login just added from the browser.
    UndoLogin { id: Uuid },
    /// The browser extension was used: counts as activity for auto-lock.
    Activity,
    /// Merge the phone's vault (an encrypted file on disk) into the open one. Answer with
    /// `PhoneMerged` or `PhoneBusy`.
    MergePhone { file: Option<PathBuf>, unchanged: bool, last_sync: Option<i64> },
    /// `show` = worth a line in the status bar.
    Phone { status: PhoneStatus, show: bool },
}

/// Window -> background
#[derive(Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum ToAgent {
    Unlocked { key: String },
    Locked,
    /// Something secret was copied; the background clears it later (even after the window closes).
    Copied { text: String, secs: u64 },
    /// The window wrote the vault file; the background should reload it.
    Saved,
    /// Settings changed (or browser pairings were removed); reload config.json.
    ConfigChanged,
    /// "Sync now" was pressed.
    SyncPhone,
    /// Merged (and saved). `Ok((phone needs the result, what happened))`
    PhoneMerged(Result<(bool, Report), String>),
    /// There are unsaved edits or the window is locked: ask again later.
    PhoneBusy,
    Quit,
}

pub fn send<W: Write, T: Serialize>(w: &mut W, msg: &T) -> std::io::Result<()> {
    let mut line = Zeroizing::new(serde_json::to_vec(msg)?);
    line.push(b'\n');
    w.write_all(&line)?;
    w.flush()
}

/// Reads one message per line until the pipe closes.
pub fn read_loop<R: Read, T: for<'de> Deserialize<'de>>(r: R, mut on_msg: impl FnMut(T)) {
    let mut reader = BufReader::new(r);
    let mut line = Zeroizing::new(String::new());
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if let Ok(msg) = serde_json::from_str::<T>(line.trim_end()) {
                    on_msg(msg);
                }
            }
        }
    }
}

pub fn key_to_hex(key: &[u8; 32]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn key_from_hex(s: &str) -> Option<Zeroizing<[u8; 32]>> {
    if s.len() != 64 {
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

    /// During an update the old tray process may open the new window.
    #[test]
    fn window_opens_from_an_older_tray() {
        let old = r#"{"t":"Init","key":null,"pending":null,"hotkey_status":{"Ok":"x"},"has_tray":true}"#;
        assert!(matches!(serde_json::from_str(old), Ok(ToWindow::Init { has_tray: true, .. })));
    }
}
