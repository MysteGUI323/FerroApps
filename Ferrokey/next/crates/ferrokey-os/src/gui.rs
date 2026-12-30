//! What a program without a console needs: message boxes, and no other output.

use std::panic;

use windows::Win32::Foundation::{CloseHandle, GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
use windows::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_SETFOREGROUND, MessageBoxW};
use windows::core::HSTRING;

/// Show `text` until the user closes it. Blocks this thread.
pub fn message_box(title: &str, text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_ICONWARNING | MB_SETFOREGROUND) };
}

/// Write nothing from here on, not even when something panics: that text can quote a secret, and whoever started this
/// program may be collecting it. The outputs are closed too, or a script that reads them would wait for as long as this
/// program runs. Call it first thing in `main`, before anything else can be using them.
pub fn no_output() {
    panic::set_hook(Box::new(|_| {}));
    // Libraries write there too, and would panic once nobody reads it any more.
    for output in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        unsafe {
            let old = GetStdHandle(output);
            let _ = SetStdHandle(output, HANDLE::default());
            if let Ok(old) = old
                && was_passed_on(old)
            {
                let _ = CloseHandle(old);
            }
        }
    }
}

/// Did this program get the handle from the one that started it? Without a console, Windows may name an output that
/// was never passed on, and its number may by now belong to something of our own. Only what's passed on is
/// inheritable. Both outputs can be the same handle: once closed, it no longer counts.
fn was_passed_on(handle: HANDLE) -> bool {
    let mut flags = 0;
    unsafe { GetHandleInformation(handle, &mut flags) }.is_ok() && flags & HANDLE_FLAG_INHERIT.0 != 0
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::SetHandleInformation;

    use super::*;

    #[test]
    fn only_handles_from_outside_are_closed() {
        let file = File::open(std::env::current_exe().unwrap()).unwrap();
        let handle = HANDLE(file.as_raw_handle());
        assert!(!was_passed_on(handle), "our own");
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }.unwrap();
        assert!(was_passed_on(handle));
        assert!(!was_passed_on(HANDLE::default()));
    }
}
