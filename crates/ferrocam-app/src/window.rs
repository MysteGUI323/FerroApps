//! Win32 pieces of the FerroCam window that eframe doesn't cover: finishing a
//! recording when Windows shuts down, noticing minimize, and finding the
//! running window from a second launch.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Shutdown::{ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, EnumWindows, GWLP_WNDPROC, GetPropW, SIZE_MAXIMIZED, SIZE_MINIMIZED,
    SIZE_RESTORED, SetPropW, SetWindowLongPtrW, WM_ENDSESSION, WM_QUERYENDSESSION, WM_SIZE,
    WNDPROC,
};
use windows::core::{BOOL, w};

use crate::ui::{Shared, on_end_session};

const MARKER: windows::core::PCWSTR = w!("FerroCamAppWindow");

struct Hook {
    prev: isize,
    shared: Arc<Shared>,
    settings_path: PathBuf,
}

static HOOK: OnceLock<Hook> = OnceLock::new();

/// Mark the window as FerroCam's and watch its shutdown and minimize messages.
pub fn install(hwnd: isize, shared: Arc<Shared>, settings_path: PathBuf) {
    let h = HWND(hwnd as *mut _);
    unsafe {
        let _ = SetPropW(h, MARKER, Some(HANDLE(std::ptr::dangling_mut())));
        let prev = SetWindowLongPtrW(h, GWLP_WNDPROC, proc as *const () as isize);
        if prev == 0 {
            return;
        }
        if HOOK
            .set(Hook {
                prev,
                shared,
                settings_path,
            })
            .is_err()
        {
            // Already hooked (one window per process): put the old one back.
            SetWindowLongPtrW(h, GWLP_WNDPROC, prev);
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(hook) = HOOK.get() else {
        return LRESULT(0);
    };
    match msg {
        WM_QUERYENDSESSION if hook.shared.recording.lock().is_ok_and(|r| r.is_some()) => unsafe {
            let _ = ShutdownBlockReasonCreate(hwnd, w!("Finishing your recording"));
        },
        WM_ENDSESSION if wparam.0 != 0 => {
            on_end_session(&hook.shared, &hook.settings_path);
            let _ = unsafe { ShutdownBlockReasonDestroy(hwnd) };
        }
        WM_SIZE => {
            let kind = wparam.0 as u32;
            if kind == SIZE_MINIMIZED {
                hook.shared.visible.store(false, Ordering::Relaxed);
            } else if kind == SIZE_RESTORED || kind == SIZE_MAXIMIZED {
                hook.shared.visible.store(true, Ordering::Relaxed);
            }
        }
        _ => {}
    }
    let prev: WNDPROC = unsafe { std::mem::transmute(hook.prev) };
    unsafe { CallWindowProcW(prev, hwnd, msg, wparam, lparam) }
}

/// The running FerroCam window, found by its marker (not just its title).
pub fn find_running() -> Option<isize> {
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> BOOL {
        if !unsafe { GetPropW(hwnd, MARKER) }.is_invalid() {
            unsafe { *(found.0 as *mut isize) = hwnd.0 as isize };
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut found: isize = 0;
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut isize as isize));
    }
    (found != 0).then_some(found)
}
