//! What a program without a console needs: message boxes, and no other output.

use std::panic;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Console::{STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_SETFOREGROUND, MessageBoxW};
use windows::core::HSTRING;

/// Show `text` until the user closes it. Blocks this thread.
pub fn message_box(title: &str, text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_ICONWARNING | MB_SETFOREGROUND) };
}

/// Write nothing from here on, not even when something panics: that text can quote a secret, and whoever started this
/// program may be collecting it.
pub fn no_output() {
    panic::set_hook(Box::new(|_| {}));
    // Libraries write there too, and would panic once nobody reads it any more.
    for output in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        let _ = unsafe { SetStdHandle(output, HANDLE::default()) };
    }
}
