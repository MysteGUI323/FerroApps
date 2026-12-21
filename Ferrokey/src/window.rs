//! Active window detection and focus helpers. Windows only for now.

use anyhow::Result;

use crate::matcher::WindowInfo;

pub struct ActiveWindow {
    pub info: WindowInfo,
    pub handle: isize,
}

#[cfg(windows)]
mod imp {
    use super::*;
    use anyhow::bail;
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{CloseHandle, HWND};
    use windows::Win32::System::Console::GetConsoleWindow;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, SW_RESTORE, SetForegroundWindow,
        ShowWindow,
    };
    use windows::core::PWSTR;

    fn hwnd(h: isize) -> HWND {
        HWND(h as *mut core::ffi::c_void)
    }

    pub fn active_window() -> Result<ActiveWindow> {
        unsafe {
            let h = GetForegroundWindow();
            if h.0.is_null() {
                bail!("no window is in focus");
            }
            let mut buf = [0u16; 512];
            let n = GetWindowTextW(h, &mut buf);
            let title = String::from_utf16_lossy(&buf[..n.max(0) as usize]);

            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let exe_path = process_exe_path(pid).unwrap_or_default();
            Ok(ActiveWindow { info: WindowInfo { title, exe_path }, handle: h.0 as isize })
        }
    }

    /// Full path of a running program's .exe.
    pub fn process_exe_path(pid: u32) -> Option<String> {
        unsafe {
            let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut pbuf = [0u16; 1024];
            let mut len = pbuf.len() as u32;
            let ok = QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, PWSTR(pbuf.as_mut_ptr()), &mut len).is_ok();
            let _ = CloseHandle(proc);
            ok.then(|| String::from_utf16_lossy(&pbuf[..len as usize]))
        }
    }

    pub fn is_foreground(handle: isize) -> bool {
        unsafe { GetForegroundWindow().0 as isize == handle }
    }

    pub fn focus(handle: isize) -> bool {
        unsafe {
            let _ = ShowWindow(hwnd(handle), SW_RESTORE);
            SetForegroundWindow(hwnd(handle)).as_bool()
        }
    }

    pub fn console_handle() -> Option<isize> {
        let h = unsafe { GetConsoleWindow() };
        (!h.0.is_null()).then_some(h.0 as isize)
    }

    /// Wait until the user lets go of Ctrl/Alt/Shift/Win from the hotkey,
    /// otherwise the typed text would turn into shortcuts.
    pub fn wait_modifiers_released(timeout: Duration) -> bool {
        let start = Instant::now();
        let keys = [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN];
        while start.elapsed() < timeout {
            let held = keys.iter().any(|k| unsafe { GetAsyncKeyState(k.0 as i32) } as u16 & 0x8000 != 0);
            if !held {
                return true;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        false
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use anyhow::bail;
    use std::time::Duration;

    pub fn active_window() -> Result<ActiveWindow> {
        bail!("active window detection is only implemented for Windows so far")
    }
    pub fn is_foreground(_: isize) -> bool {
        true
    }
    pub fn process_exe_path(pid: u32) -> Option<String> {
        std::fs::read_link(format!("/proc/{pid}/exe")).ok().map(|p| p.to_string_lossy().into_owned())
    }
    pub fn focus(_: isize) -> bool {
        false
    }
    pub fn console_handle() -> Option<isize> {
        None
    }
    pub fn wait_modifiers_released(_: Duration) -> bool {
        true
    }
}

pub use imp::*;
