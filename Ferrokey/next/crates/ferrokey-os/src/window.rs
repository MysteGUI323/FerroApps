//! The window in front, the program behind it, and waiting for the user's hands to leave the keyboard.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use std::{io, thread};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId};
use windows::core::PWSTR;

pub struct ActiveWindow {
    pub title: String,
    /// Empty if Windows won't say.
    pub exe_path: String,
    pub handle: isize,
}

pub fn active_window() -> io::Result<ActiveWindow> {
    let window = unsafe { GetForegroundWindow() };
    if window.0.is_null() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no window is in focus"));
    }
    let mut buf = [0u16; 512];
    let len = unsafe { GetWindowTextW(window, &mut buf) };
    let title = String::from_utf16_lossy(&buf[..len.max(0) as usize]);
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    let exe_path = process_exe(pid).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(ActiveWindow { title, exe_path, handle: window.0 as isize })
}

/// Full path of a running program's .exe.
pub(crate) fn process_exe(pid: u32) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let process = OwnedHandle::from_raw_handle(process.0);
        let into = PWSTR(buf.as_mut_ptr());
        QueryFullProcessImageNameW(HANDLE(process.as_raw_handle()), PROCESS_NAME_WIN32, into, &mut len).ok()?;
    }
    Some(OsString::from_wide(&buf[..len as usize]).into())
}

/// Wait until the user lets go of Ctrl/Alt/Shift/Win, otherwise the typed text would turn into shortcuts.
/// False if they're still held after `timeout`.
pub fn wait_modifiers_released(timeout: Duration) -> bool {
    let keys = [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN];
    wait_while(timeout, || keys.iter().any(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0))
}

fn wait_while(timeout: Duration, mut held: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while held() {
        if start.elapsed() >= timeout {
            return false;
        }
        thread::sleep(Duration::from_millis(15));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipe::same_program;

    #[test]
    fn a_running_program_is_found_by_its_id() {
        let me = std::env::current_exe().unwrap();
        assert!(same_program(&process_exe(std::process::id()).unwrap(), &me));
        // Windows' own idle process, which has no file.
        assert_eq!(process_exe(0), None);
    }

    #[test]
    fn waits_until_the_keys_are_up() {
        let long = Duration::from_secs(20);
        assert!(wait_while(Duration::ZERO, || false));
        let mut looks = 0;
        assert!(wait_while(long, || {
            looks += 1;
            looks < 4
        }));
        assert_eq!(looks, 4);
        assert!(!wait_while(Duration::from_millis(40), || true));
    }
}
