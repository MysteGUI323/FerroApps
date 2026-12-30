//! The real program, in a folder of its own. Its icon shows for a moment.
// A release build ignores FERROKEY_TEST_DIR and would use the user's own folder.
#![cfg(debug_assertions)]

use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use tempfile::{TempDir, tempdir};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::WaitForInputIdle;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
};
use windows::core::BOOL;

const LONG: Duration = Duration::from_secs(20);

struct Tray {
    program: Child,
    _dir: TempDir,
}

impl Tray {
    fn start(output: fn() -> Stdio) -> Self {
        let dir = tempdir().unwrap();
        let program = Command::new(env!("CARGO_BIN_EXE_ferrokey-gui"))
            .arg("--tray")
            .env("FERROKEY_TEST_DIR", dir.path())
            .stdin(Stdio::null())
            .stdout(output())
            .stderr(output())
            .spawn()
            .unwrap();
        let tray = Self { program, _dir: dir };
        // Until it waits for messages, which is once everything is up.
        let idle = unsafe { WaitForInputIdle(HANDLE(tray.program.as_raw_handle()), LONG.as_millis() as u32) };
        assert_eq!(idle, 0);
        tray
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

/// Otherwise a script that starts it and reads its output would wait for as long as it runs.
#[test]
fn it_lets_go_of_its_output() {
    let mut tray = Tray::start(Stdio::piped);
    let (tell, told) = mpsc::channel();
    let outputs: [Box<dyn Read + Send>; 2] =
        [Box::new(tray.program.stdout.take().unwrap()), Box::new(tray.program.stderr.take().unwrap())];
    for mut output in outputs {
        let tell = tell.clone();
        thread::spawn(move || {
            let mut said = Vec::new();
            output.read_to_end(&mut said).unwrap();
            tell.send(said).unwrap();
        });
    }
    for _ in 0..2 {
        assert_eq!(told.recv_timeout(LONG).expect("it still holds its output"), b"");
    }
    assert!(tray.program.try_wait().unwrap().is_none());
}

/// Without its hidden window there's no icon and no Quit, so nobody could end it.
#[test]
fn it_ends_when_its_window_is_closed() {
    let mut tray = Tray::start(Stdio::null);
    let window = icon_window(tray.program.id()).expect("no hidden window");
    unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) }.unwrap();
    let start = Instant::now();
    loop {
        if let Some(status) = tray.program.try_wait().unwrap() {
            assert!(status.success());
            return;
        }
        assert!(start.elapsed() < LONG, "it still runs");
        thread::sleep(Duration::from_millis(50));
    }
}

/// tray-icon's window in the program with this id.
fn icon_window(pid: u32) -> Option<HWND> {
    struct Search {
        pid: u32,
        found: Option<HWND>,
    }
    unsafe extern "system" fn look(window: HWND, search: LPARAM) -> BOOL {
        let search = unsafe { &mut *(search.0 as *mut Search) };
        let (mut pid, mut class) = (0, [0; 64]);
        let len = unsafe {
            GetWindowThreadProcessId(window, Some(&mut pid));
            GetClassNameW(window, &mut class)
        };
        if pid == search.pid && String::from_utf16_lossy(&class[..len as usize]) == "tray_icon_app" {
            search.found = Some(window);
        }
        true.into()
    }
    let mut search = Search { pid, found: None };
    unsafe { EnumWindows(Some(look), LPARAM(&raw mut search as isize)) }.unwrap();
    search.found
}
