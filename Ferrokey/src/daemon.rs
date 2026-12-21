//! `ferrokey run`: waits for the global hotkey, finds the entry for the
//! focused program and auto-types it.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};

use crate::autotype;
use crate::entry::MatchRule;
use crate::matcher::{self, WindowInfo};
use crate::vault::Vault;
use crate::window::{self, ActiveWindow};

/// Parsed hotkey, e.g. "ctrl+alt+a".
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// Windows virtual-key code.
    pub vk: u32,
}

pub fn parse_hotkey(s: &str) -> Result<Hotkey> {
    let mut hk = Hotkey { ctrl: false, alt: false, shift: false, win: false, vk: 0 };
    for part in s.split('+').map(|p| p.trim().to_lowercase()) {
        match part.as_str() {
            "ctrl" | "control" => hk.ctrl = true,
            "alt" => hk.alt = true,
            "shift" => hk.shift = true,
            "win" | "super" | "meta" => hk.win = true,
            k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => {
                hk.vk = k.to_ascii_uppercase().as_bytes()[0] as u32;
            }
            k if k.starts_with('f') && k[1..].parse::<u32>().is_ok_and(|n| (1..=24).contains(&n)) => {
                hk.vk = 0x6F + k[1..].parse::<u32>().unwrap();
            }
            "insert" => hk.vk = 0x2D,
            "space" => hk.vk = 0x20,
            other => bail!("unknown key '{other}' in hotkey '{s}'"),
        }
    }
    if hk.vk == 0 {
        bail!("hotkey '{s}' has no main key");
    }
    if !(hk.ctrl || hk.alt || hk.win) && !(0x70..=0x87).contains(&hk.vk) {
        bail!("hotkey '{s}' needs Ctrl, Alt or Win so it doesn't steal normal typing");
    }
    Ok(hk)
}

pub const BROWSERS: [&str; 9] = [
    "chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "opera_gx.exe",
    "vivaldi.exe", "zen.exe", "librewolf.exe",
];

pub struct Daemon {
    path: PathBuf,
    vault: Option<Vault>,
    unlocked_at: Instant,
    lock_after: Duration,
}

fn prompt(msg: &str) -> String {
    print!("{msg}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);
    line.trim().to_string()
}

impl Daemon {
    pub fn new(vault: Vault, lock_after: Duration) -> Self {
        Self { path: vault.path().to_path_buf(), vault: Some(vault), unlocked_at: Instant::now(), lock_after }
    }

    fn ensure_unlocked(&mut self) -> Result<&mut Vault> {
        if self.unlocked_at.elapsed() > self.lock_after {
            self.vault = None; // dropping zeroizes the secrets
        }
        if self.vault.is_none() {
            println!("\nVault is locked.");
            let pw = crate::prompt::password("Master password: ")?;
            self.vault = Some(Vault::open(&self.path, &pw)?);
        }
        self.unlocked_at = Instant::now();
        Ok(self.vault.as_mut().unwrap())
    }

    pub fn lock_if_idle(&mut self) {
        if self.vault.is_some() && self.unlocked_at.elapsed() > self.lock_after {
            self.vault = None;
            println!("[locked after {} min idle]", self.lock_after.as_secs() / 60);
        }
    }

    /// Called on every hotkey press.
    pub fn on_hotkey(&mut self) {
        if let Err(e) = self.handle() {
            println!("! {e:#}");
        }
        println!("\nWaiting for hotkey...");
    }

    fn handle(&mut self) -> Result<()> {
        let target = window::active_window()?;
        let console = window::console_handle();
        if Some(target.handle) == console {
            bail!("the focused window is ferrokey itself; focus the login window first");
        }
        let exe = target.info.exe_name().to_string();
        println!("\nFocused: \"{}\"  [{}]", target.info.title, exe);

        let mut used_console = false;
        let vault_was_locked = self.vault.is_none() || self.unlocked_at.elapsed() > self.lock_after;
        if vault_was_locked {
            used_console = true;
            focus_console(console);
        }
        let vault = self.ensure_unlocked()?;
        let cands = matcher::find_candidates(&vault.data.entries, &target.info);

        let chosen = match matcher::clear_winner(&cands) {
            Some(i) => i,
            None => {
                used_console = true;
                focus_console(console);
                let idx: Vec<usize> = cands.iter().map(|c| c.index).collect();
                let Some(i) = pick(vault, &idx, &target.info)? else {
                    println!("Cancelled.");
                    return Ok(());
                };
                maybe_remember(vault, i, &target.info)?;
                i
            }
        };

        let entry = &vault.data.entries[chosen];
        let actions = autotype::plan(entry, entry.sequence())?;
        println!("Typing \"{}\" ({})", entry.title, entry.login_name());
        type_into(&target, used_console, &actions)
    }
}

fn focus_console(console: Option<isize>) {
    if let Some(c) = console
        && !window::focus(c) {
            println!("(switch to this window to continue)");
        }
}

pub fn type_into(target: &ActiveWindow, refocus: bool, actions: &[autotype::Action]) -> Result<()> {
    if refocus {
        window::focus(target.handle);
        std::thread::sleep(Duration::from_millis(250));
    }
    if !window::wait_modifiers_released(Duration::from_secs(3)) {
        bail!("modifier keys still held down; not typing");
    }
    // Last check: never type secrets into a window the user didn't pick.
    if !window::is_foreground(target.handle) {
        bail!("focus moved to another window; not typing (press the hotkey again)");
    }
    autotype::execute(actions, 20)
}

/// Console picker. `idx` = candidates; empty means "nothing matched, search everything".
fn pick(vault: &Vault, idx: &[usize], _win: &WindowInfo) -> Result<Option<usize>> {
    let mut list: Vec<usize> = idx.to_vec();
    if list.is_empty() {
        println!("No entry is linked to this window.");
    }
    loop {
        if !list.is_empty() {
            for (n, &i) in list.iter().enumerate().take(20) {
                let e = &vault.data.entries[i];
                let group = if e.group.is_empty() { String::new() } else { format!(" [{}]", e.group) };
                println!("  {}) {} - {}{}", n + 1, e.title, e.login_name(), group);
            }
            if list.len() > 20 {
                println!("  ... {} more, search to narrow it down", list.len() - 20);
            }
        }
        let ans = prompt(if list.is_empty() {
            "Search entries (empty = cancel): "
        } else {
            "Number to type (Enter = 1, text = search, q = cancel): "
        });
        if ans.eq_ignore_ascii_case("q") || (ans.is_empty() && list.is_empty()) {
            return Ok(None);
        }
        if ans.is_empty() {
            return Ok(Some(list[0]));
        }
        if let Ok(n) = ans.parse::<usize>() {
            if (1..=list.len().min(20)).contains(&n) {
                return Ok(Some(list[n - 1]));
            }
            println!("No option {n}.");
            continue;
        }
        let q = ans.to_lowercase();
        list = vault
            .data
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.title.to_lowercase().contains(&q)
                    || e.login_name().to_lowercase().contains(&q)
                    || e.urls.iter().any(|u| u.to_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect();
        if list.is_empty() {
            println!("Nothing found for '{ans}'.");
        }
    }
}

/// The rule that would link an entry to this window (its exe).
/// None for browsers: they host every site, and page titles are too generic
/// ("Sign in") to link safely. Browser tabs are matched by the entry's URLs instead.
pub fn suggested_rule(win: &WindowInfo) -> Option<MatchRule> {
    let exe = win.exe_name().to_string();
    if exe.is_empty() || BROWSERS.contains(&exe.to_lowercase().as_str()) {
        return None;
    }
    Some(MatchRule { exe: Some(exe), title: None })
}

/// Offer to link the chosen entry to this program, so next time it types right away.
fn maybe_remember(vault: &mut Vault, i: usize, win: &WindowInfo) -> Result<()> {
    let Some(rule) = suggested_rule(win) else { return Ok(()) };
    if vault.data.entries[i].rules.contains(&rule) {
        return Ok(());
    }
    let ans = prompt(&format!("Link \"{}\" to {rule} for next time? [y/N] ", vault.data.entries[i].title));
    if ans.eq_ignore_ascii_case("y") {
        vault.data.entries[i].rules.push(rule);
        vault.save()?;
        println!("Saved.");
    }
    Ok(())
}

#[cfg(windows)]
pub fn run(mut daemon: Daemon, hk: Hotkey, hotkey_text: &str) -> Result<()> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
        UnregisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{MSG, PeekMessageW, PM_REMOVE, WM_HOTKEY};

    let mut mods = MOD_NOREPEAT;
    if hk.ctrl {
        mods |= MOD_CONTROL;
    }
    if hk.alt {
        mods |= MOD_ALT;
    }
    if hk.shift {
        mods |= MOD_SHIFT;
    }
    if hk.win {
        mods |= MOD_WIN;
    }
    const ID: i32 = 0xF0C;
    unsafe { RegisterHotKey(None, ID, HOT_KEY_MODIFIERS(mods.0), hk.vk) }.map_err(|e| {
        anyhow::anyhow!("couldn't register {hotkey_text}; another app probably uses it ({e}). Try --hotkey")
    })?;
    println!("ferrokey is running. Focus a login field and press {hotkey_text}. Ctrl+C to quit.");
    println!("Waiting for hotkey...");

    // Polling loop (instead of GetMessage) so the idle auto-lock also fires while nothing happens.
    let mut msg = MSG::default();
    loop {
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_HOTKEY && msg.wParam.0 as i32 == ID {
                daemon.on_hotkey();
            }
        }
        daemon.lock_if_idle();
        std::thread::sleep(Duration::from_millis(30));
    }
    #[allow(unreachable_code)]
    {
        let _ = unsafe { UnregisterHotKey(None, ID) };
        Ok(())
    }
}

#[cfg(not(windows))]
pub fn run(_daemon: Daemon, _hk: Hotkey, _hotkey_text: &str) -> Result<()> {
    bail!("the hotkey daemon is Windows-only for now; use `ferrokey type <entry>` instead")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkeys() {
        let h = parse_hotkey("Ctrl+Alt+A").unwrap();
        assert!(h.ctrl && h.alt && !h.shift);
        assert_eq!(h.vk, b'A' as u32);
        assert_eq!(parse_hotkey("f9").unwrap().vk, 0x78);
        assert!(parse_hotkey("a").is_err());
        assert!(parse_hotkey("ctrl+alt").is_err());
        assert!(parse_hotkey("ctrl+banana").is_err());
    }
}
