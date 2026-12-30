//! Reading the keyboard in a console without showing what's typed.

use std::io;
use std::os::windows::io::AsRawHandle;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Console::{
    CONSOLE_MODE, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, ENABLE_VIRTUAL_TERMINAL_INPUT,
    GetConsoleMode, ReadConsoleW, SetConsoleMode,
};

/// The console works as before once this is dropped.
pub struct HiddenInput {
    input: HANDLE,
    before: CONSOLE_MODE,
}

impl HiddenInput {
    /// None if the input isn't a console, but for example a file.
    pub fn start() -> io::Result<Option<Self>> {
        let input = HANDLE(io::stdin().as_raw_handle());
        let mut before = CONSOLE_MODE::default();
        if unsafe { GetConsoleMode(input, &mut before) }.is_err() {
            return Ok(None);
        }
        let off = ENABLE_ECHO_INPUT | ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT | ENABLE_VIRTUAL_TERMINAL_INPUT;
        unsafe { SetConsoleMode(input, before & !off) }?;
        Ok(Some(Self { input, before }))
    }

    /// Wait for the next UTF-16 unit. Enter is `\r`, Ctrl+C is 3; keys without a character are skipped.
    ///
    /// Windows makes the characters out of the keys, so AltGr, Alt codes, dead keys and pasted text all work.
    pub fn next_unit(&mut self) -> io::Result<u16> {
        let (mut unit, mut count) = (0u16, 0);
        unsafe { ReadConsoleW(self.input, (&raw mut unit).cast(), 1, &mut count, None) }?;
        if count == 0 { Err(io::ErrorKind::UnexpectedEof.into()) } else { Ok(unit) }
    }
}

impl Drop for HiddenInput {
    fn drop(&mut self) {
        let _ = unsafe { SetConsoleMode(self.input, self.before) };
    }
}
