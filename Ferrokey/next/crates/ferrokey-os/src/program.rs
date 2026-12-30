//! Starting another program that outlives this one.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateProcessW, DETACHED_PROCESS, PROCESS_INFORMATION, STARTUPINFOW, WaitForSingleObject,
};
use windows::core::{HSTRING, PWSTR};

pub struct Started(OwnedHandle);

impl Started {
    pub fn has_ended(&self) -> bool {
        unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), 0) == WAIT_OBJECT_0 }
    }
}

/// Start `exe`, sharing nothing with it. `std`'s `Command` always passes handles on, and whoever reads this program's
/// output would then wait for the new one to end too. It gets no console either, so Ctrl+C and closing the window
/// don't reach it.
pub fn start(exe: &Path, argument: &str) -> io::Result<Started> {
    let mut line: Vec<u16> = HSTRING::from(format!("\"{}\" {argument}\0", exe.display())).to_vec();
    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut made = PROCESS_INFORMATION::default();
    // In this program's current folder, it would keep that from being deleted, or its drive from being removed.
    let folder = HSTRING::from(exe.parent().unwrap_or(exe));
    unsafe {
        CreateProcessW(
            &HSTRING::from(exe),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            DETACHED_PROCESS,
            None,
            &folder,
            &startup,
            &mut made,
        )?;
        drop(OwnedHandle::from_raw_handle(made.hThread.0));
        Ok(Started(OwnedHandle::from_raw_handle(made.hProcess.0)))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use std::{env, thread};

    use windows::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows::Win32::System::Threading::TerminateProcess;

    use super::*;

    #[test]
    fn it_runs_with_its_argument_and_ends() {
        // This test program again, which only does something harmless when it's told this.
        let me = start(&env::current_exe().unwrap(), "--list").unwrap();
        let began = Instant::now();
        while !me.has_ended() {
            assert!(began.elapsed() < Duration::from_secs(20));
            thread::sleep(Duration::from_millis(10));
        }
        let gone = env::current_exe().unwrap().with_file_name("gone.exe");
        assert_eq!(start(&gone, "").err().unwrap().kind(), io::ErrorKind::NotFound);
    }

    /// As when a script reads this program's output: it ends with this program, not with the new one.
    #[test]
    fn it_gets_no_handles() {
        let (mut from, to) = io::pipe().unwrap();
        unsafe { SetHandleInformation(HANDLE(to.as_raw_handle()), HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }
            .unwrap();
        let ping = PathBuf::from(env::var_os("WINDIR").unwrap()).join(r"System32\PING.EXE");
        let started = start(&ping, "-n 60 127.0.0.1").unwrap();
        drop(to);
        let (tell, told) = mpsc::channel();
        thread::spawn(move || tell.send(from.read(&mut [0]).unwrap()));
        let read = told.recv_timeout(Duration::from_secs(20));
        let runs = !started.has_ended();
        unsafe { TerminateProcess(HANDLE(started.0.as_raw_handle()), 1) }.unwrap();
        assert_eq!((read, runs), (Ok(0), true));
    }
}
