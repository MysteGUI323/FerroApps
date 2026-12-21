//! Global hotkey listener on its own thread (Windows).

use anyhow::Result;

use crate::daemon::Hotkey;
use crate::window::ActiveWindow;

/// Registers the hotkey on a background thread. Each press captures the focused window
/// right away (before anything can change focus) and hands it to `on_press`.
/// Returns an error if the hotkey is already taken by another program.
#[cfg(windows)]
pub fn spawn<F>(hk: Hotkey, on_press: F) -> Result<()>
where
    F: Fn(ActiveWindow) + Send + 'static,
{
    use std::sync::mpsc;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

    const ID: i32 = 0xF0D;
    let (tx, rx) = mpsc::channel::<std::result::Result<(), String>>();
    std::thread::spawn(move || {
        let mut mods = MOD_NOREPEAT;
        for (on, m) in [(hk.ctrl, MOD_CONTROL), (hk.alt, MOD_ALT), (hk.shift, MOD_SHIFT), (hk.win, MOD_WIN)] {
            if on {
                mods |= m;
            }
        }
        // The hotkey belongs to this thread, so its messages arrive in this thread's queue.
        let reg = unsafe { RegisterHotKey(None, ID, HOT_KEY_MODIFIERS(mods.0), hk.vk) };
        let ok = reg.is_ok();
        let _ = tx.send(reg.map_err(|e| e.to_string()));
        if !ok {
            return;
        }
        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
            if msg.message == WM_HOTKEY && msg.wParam.0 as i32 == ID {
                if let Ok(w) = crate::window::active_window() {
                    on_press(w);
                }
            }
        }
    });
    match rx.recv() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => anyhow::bail!("hotkey is taken by another program ({e})"),
        Err(_) => anyhow::bail!("hotkey thread failed to start"),
    }
}

#[cfg(not(windows))]
pub fn spawn<F>(_hk: Hotkey, _on_press: F) -> Result<()>
where
    F: Fn(ActiveWindow) + Send + 'static,
{
    anyhow::bail!("global hotkey is Windows-only for now")
}
