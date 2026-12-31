//! Local connection between Ferrokey's programs: a named pipe that only your user account (and SYSTEM) can open and
//! that refuses network clients. Each end can tell which program is at the other.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{io, mem, thread};

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_ANONYMOUS};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    WaitNamedPipeW,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{HSTRING, PWSTR};

use crate::window::process_exe;

/// More than Ferrokey ever needs, and few enough that a client gone wild can't use up the threads.
const MAX_CONNECTIONS: usize = 32;
const BUFFER: u32 = 64 * 1024;
const RETRY: Duration = Duration::from_millis(500);
/// How long `connect` waits for the server to be ready for one more client.
const BUSY: Duration = Duration::from_secs(2);

/// Do both paths lead to the same program file? Windows reports a running program's real
/// path, so folder links (junctions) are followed first. False if either file is missing.
pub fn same_program(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Connect to the server that has the name. Refuses any program but `server_exe`, so an impostor
/// that grabbed the name gets nothing, not even the right to act as this user.
pub fn connect(name: &str, server_exe: &Path) -> io::Result<File> {
    let path = full_name(name);
    let give_up = Instant::now() + BUSY;
    let pipe = loop {
        let mut how = OpenOptions::new();
        how.read(true).write(true).security_qos_flags(SECURITY_ANONYMOUS.0);
        match how.open(&path) {
            Err(e) if is(&e, ERROR_PIPE_BUSY.0) && Instant::now() < give_up => {
                let _ = unsafe { WaitNamedPipeW(&HSTRING::from(&path), 100) };
            }
            opened => break opened?,
        }
    };
    let mut pid = 0;
    unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut pid) }?;
    if !process_exe(pid).is_some_and(|exe| same_program(&exe, server_exe)) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the pipe is not served by Ferrokey"));
    }
    Ok(pipe)
}

/// Take the name, then answer on background threads for as long as this program runs. Every connection gets a thread
/// of its own, which calls `on_conn` with the calling program. Fails if another program already has the name, so
/// nothing can pass for Ferrokey.
pub fn listen(name: &str, on_conn: impl Fn(File, PathBuf) + Send + Sync + 'static) -> io::Result<()> {
    let name = HSTRING::from(full_name(name));
    let access = OnlyYou::new()?;
    let first = create(&name, &access, true).map_err(|e| {
        if is(&e, ERROR_ACCESS_DENIED.0) || is(&e, ERROR_PIPE_BUSY.0) {
            let message = "Ferrokey's connection is already taken by another program";
            return io::Error::new(io::ErrorKind::AlreadyExists, message);
        }
        e
    })?;
    thread::Builder::new().spawn(move || accept(&name, &access, first, Arc::new(on_conn)))?;
    Ok(())
}

fn accept(
    name: &HSTRING,
    access: &OnlyYou,
    mut pipe: OwnedHandle,
    on_conn: Arc<impl Fn(File, PathBuf) + Send + Sync + 'static>,
) {
    // Each connection holds a copy, so the copies count them, however they end.
    let places = Arc::new(());
    loop {
        wait_for_client(&pipe);
        // Made before this one can close: with none left, another program could take the name.
        let next = loop {
            match create(name, access, false) {
                Ok(next) => break next,
                Err(_) => thread::sleep(RETRY),
            }
        };
        let client = mem::replace(&mut pipe, next);
        // Dropping `client` closes the connection.
        let Some(exe) = client_exe(&client) else { continue };
        if Arc::strong_count(&places) > MAX_CONNECTIONS {
            continue;
        }
        let (on_conn, place) = (on_conn.clone(), places.clone());
        // Without a thread to spare, this one is closed too.
        let _ = thread::Builder::new().spawn(move || {
            let _place = place;
            on_conn(File::from(client), exe);
        });
    }
}

fn wait_for_client(pipe: &OwnedHandle) {
    let pipe = HANDLE(pipe.as_raw_handle());
    while let Err(e) = unsafe { ConnectNamedPipe(pipe, None) } {
        if e.code() == ERROR_PIPE_CONNECTED.to_hresult() {
            return;
        }
        // It came and went. The pipe is used again rather than closed, to keep the name.
        let gone = e.code() == ERROR_NO_DATA.to_hresult();
        if unsafe { DisconnectNamedPipe(pipe) }.is_err() || !gone {
            thread::sleep(RETRY);
        }
    }
}

fn client_exe(pipe: &OwnedHandle) -> Option<PathBuf> {
    let mut pid = 0;
    unsafe { GetNamedPipeClientProcessId(HANDLE(pipe.as_raw_handle()), &mut pid) }.ok()?;
    process_exe(pid)
}

fn create(name: &HSTRING, access: &OnlyYou, first: bool) -> io::Result<OwnedHandle> {
    let mut mode = PIPE_ACCESS_DUPLEX;
    if first {
        mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let kind = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    unsafe {
        let attributes = access.attributes();
        let pipe = CreateNamedPipeW(name, mode, kind, PIPE_UNLIMITED_INSTANCES, BUFFER, BUFFER, 0, Some(&attributes));
        if pipe.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle::from_raw_handle(pipe.0))
    }
}

fn full_name(name: &str) -> String {
    format!(r"\\.\pipe\{name}")
}

fn is(e: &io::Error, code: u32) -> bool {
    e.raw_os_error() == Some(code as i32)
}

/// Access for your user account and SYSTEM only; nothing inherited or by default.
pub(crate) struct OnlyYou(PSECURITY_DESCRIPTOR);

// Never changed after it's made.
unsafe impl Send for OnlyYou {}

impl OnlyYou {
    pub(crate) fn new() -> io::Result<Self> {
        // Your account by its own id. "The owner" isn't always you: what a program run as administrator
        // makes can belong to all administrators.
        let you = user_sid()?;
        let sddl = HSTRING::from(format!("O:{you}D:P(A;;GA;;;{you})(A;;GA;;;SY)"));
        let mut made = PSECURITY_DESCRIPTOR::default();
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut made, None) }?;
        Ok(Self(made))
    }

    /// Only valid as long as `self`. The handle made with it isn't passed on to programs started from here.
    pub(crate) fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0.0,
            bInheritHandle: false.into(),
        }
    }
}

impl Drop for OnlyYou {
    fn drop(&mut self) {
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

fn user_sid() -> io::Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = OwnedHandle::from_raw_handle(token.0);
        // u64 for the alignment. An id has at most 68 bytes, after 16 for the rest.
        let mut buf = [0u64; 16];
        let (into, len) = (buf.as_mut_ptr().cast::<c_void>(), size_of_val(&buf) as u32);
        GetTokenInformation(HANDLE(token.as_raw_handle()), TokenUser, Some(into), len, &mut 0)?;
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text)?;
        let sid = text.to_string();
        LocalFree(Some(HLOCAL(text.0.cast())));
        sid.map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SE_KERNEL_OBJECT,
    };
    use windows::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION};

    use super::*;

    #[test]
    fn only_you_and_the_system_get_in() {
        let name = format!("ferrokey-test-{}", uuid::Uuid::new_v4());
        listen(&name, |_, _| {}).unwrap();
        let pipe = connect(&name, &std::env::current_exe().unwrap()).unwrap();
        let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        let mut found = PSECURITY_DESCRIPTOR::default();
        let mut text = PWSTR::null();
        let sddl = unsafe {
            let pipe = HANDLE(pipe.as_raw_handle());
            GetSecurityInfo(pipe, SE_KERNEL_OBJECT, what, None, None, None, None, Some(&mut found)).ok().unwrap();
            ConvertSecurityDescriptorToStringSecurityDescriptorW(found, SDDL_REVISION_1, what, &mut text, None)
                .unwrap();
            text.to_string().unwrap()
        };
        let you = user_sid().unwrap();
        assert!(you.starts_with("S-1-"));
        // FA: full access.
        assert_eq!(sddl, format!("O:{you}D:P(A;;FA;;;{you})(A;;FA;;;SY)"));
    }
}
