//! Win32 pieces of the FerroCam window that eframe doesn't cover: finishing a
//! recording when Windows shuts down, noticing minimize, and finding the
//! running window from a second launch.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Shutdown::{ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, EnumWindows, GWLP_WNDPROC, GetPropW, SIZE_MAXIMIZED,
    SIZE_MINIMIZED, SIZE_RESTORED, SetPropW, SetWindowLongPtrW, WM_ENDSESSION, WM_QUERYENDSESSION,
    WM_SIZE, WNDPROC,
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

/// What the window procedure must do with the shutdown block after a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    Nothing,
    BlockShutdown,
    ReleaseShutdown,
}

/// The FerroCam side of a window message (no Win32 calls, so it's testable).
pub(crate) fn on_message(shared: &Shared, msg: u32, wparam: usize, settings_path: &Path) -> Effect {
    match msg {
        WM_QUERYENDSESSION if shared.recording_busy() => Effect::BlockShutdown,
        WM_ENDSESSION => {
            // wparam 0: the shutdown was cancelled; keep recording.
            if wparam != 0 {
                on_end_session(shared, settings_path);
            }
            Effect::ReleaseShutdown
        }
        WM_SIZE => {
            let kind = wparam as u32;
            if kind == SIZE_MINIMIZED {
                shared.visible.store(false, Ordering::Relaxed);
            } else if kind == SIZE_RESTORED || kind == SIZE_MAXIMIZED {
                shared.visible.store(true, Ordering::Relaxed);
            }
            Effect::Nothing
        }
        _ => Effect::Nothing,
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(hook) = HOOK.get() else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };
    match on_message(&hook.shared, msg, wparam.0, &hook.settings_path) {
        Effect::BlockShutdown => unsafe {
            let _ = ShutdownBlockReasonCreate(hwnd, w!("Finishing your recording"));
        },
        Effect::ReleaseShutdown => unsafe {
            let _ = ShutdownBlockReasonDestroy(hwnd);
        },
        Effect::Nothing => {}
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recorder::Recorder;
    use crate::ui::Recording;
    use crate::vcam_link::VcamLink;
    use ferrocam_core::Settings;
    use std::time::Instant;
    use windows::Win32::UI::WindowsAndMessaging::WM_PAINT;

    fn shared() -> Shared {
        Shared::with_link(
            Settings::default(),
            true,
            VcamLink::with_name(format!("Local\\FerroCamWinTest-{}", std::process::id())),
        )
    }

    fn record(s: &Shared) {
        *s.recording.lock().unwrap() = Some(Recording {
            recorder: Recorder::with_encoder(4, 4, |rx| {
                for _ in rx {}
                Ok(())
            }),
            started: Instant::now(),
            path: PathBuf::from("clip.mp4"),
        });
    }

    #[test]
    fn shutdown_is_held_only_while_recording() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.toml");
        let s = shared();
        assert_eq!(
            on_message(&s, WM_QUERYENDSESSION, 0, &path),
            Effect::Nothing
        );
        record(&s);
        assert_eq!(
            on_message(&s, WM_QUERYENDSESSION, 0, &path),
            Effect::BlockShutdown
        );
    }

    #[test]
    fn a_cancelled_shutdown_keeps_recording_but_releases_the_block() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.toml");
        let s = shared();
        record(&s);
        assert_eq!(
            on_message(&s, WM_ENDSESSION, 0, &path),
            Effect::ReleaseShutdown
        );
        assert!(
            s.recording.lock().unwrap().is_some(),
            "cancelled shutdown stopped the recording"
        );
        assert!(!path.exists());
    }

    #[test]
    fn a_real_shutdown_finishes_and_saves() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.toml");
        let s = shared();
        record(&s);
        assert_eq!(
            on_message(&s, WM_ENDSESSION, 1, &path),
            Effect::ReleaseShutdown
        );
        assert!(s.recording.lock().unwrap().is_none());
        assert!(path.exists(), "settings not saved");
    }

    #[test]
    fn minimize_hides_and_restore_shows() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.toml");
        let s = shared();
        on_message(&s, WM_SIZE, SIZE_MINIMIZED as usize, &path);
        assert!(!s.visible.load(Ordering::Relaxed));
        on_message(&s, WM_SIZE, SIZE_RESTORED as usize, &path);
        assert!(s.visible.load(Ordering::Relaxed));
        on_message(&s, WM_SIZE, SIZE_MINIMIZED as usize, &path);
        on_message(&s, WM_SIZE, SIZE_MAXIMIZED as usize, &path);
        assert!(s.visible.load(Ordering::Relaxed));
        assert_eq!(on_message(&s, WM_PAINT, 0, &path), Effect::Nothing);
    }
}
