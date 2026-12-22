//! Local connection between the browser helper (ferrokey-host) and the ferrokey app.
//!
//! Windows: a named pipe that only your user account (and SYSTEM) can open, that
//! refuses network clients, and whose server checks that the connecting program
//! is the ferrokey-host.exe sitting next to it. Other platforms use a Unix socket
//! with owner-only permissions (development only).

use std::io;
use std::path::PathBuf;

/// The extension's fixed ID (derived from the public key in its manifest.json).
pub const EXTENSION_ID: &str = "fhcgmeokgpcplikdhadhhpgahebmmhap";
pub const HOST_NAME: &str = "com.ferrokey.host";

pub fn host_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.with_file_name(if cfg!(windows) { "ferrokey-host.exe" } else { "ferrokey-host" }))
}

/// Do both paths lead to the same program file? Windows reports a running program's real
/// path, so folder links (junctions) are followed first. False if either file is missing.
#[cfg(windows)]
fn same_program(a: &std::path::Path, b: &std::path::Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn manifest_json(host_path: &str) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "name": HOST_NAME,
        "description": "ferrokey password manager",
        "path": host_path,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    }))
    .unwrap()
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::fs::File;
    use std::os::windows::io::FromRawHandle;
    use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows::core::{HSTRING, w};

    pub type Conn = File;

    fn pipe_name() -> String {
        let user: String = std::env::var("USERNAME")
            .unwrap_or_default()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        format!(r"\\.\pipe\ferrokey-browser-{user}")
    }

    /// Connect to the ferrokey app. Refuses anything that isn't the ferrokey-gui.exe
    /// next to this program, so an impostor that grabbed the pipe name gets nothing.
    pub fn connect() -> io::Result<Conn> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
        let file = std::fs::OpenOptions::new().read(true).write(true).open(pipe_name())?;
        let expected = std::env::current_exe()?.with_file_name("ferrokey-gui.exe");
        let mut pid = 0u32;
        let ok = unsafe { GetNamedPipeServerProcessId(HANDLE(file.as_raw_handle()), &mut pid) }.is_ok()
            && crate::window::process_exe_path(pid).is_some_and(|p| same_program(p.as_ref(), &expected));
        if !ok {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the pipe is not served by ferrokey"));
        }
        Ok(file)
    }

    /// Accept connections on a background thread. Fails if another program already
    /// owns the pipe name (so nothing can impersonate ferrokey).
    pub fn listen<F: Fn(Conn) + Send + 'static>(on_conn: F) -> io::Result<()> {
        let expected = host_exe().unwrap_or_default();
        let name = HSTRING::from(pipe_name());

        // Owner (you) and SYSTEM only; no inherited or default access.
        let mut psd = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w!("D:P(A;;GA;;;OW)(A;;GA;;;SY)"),
                SDDL_REVISION_1,
                &mut psd,
                None,
            )
        }
        .map_err(io::Error::other)?;
        let psd_raw = psd.0 as usize;

        let create = move |first: bool| -> HANDLE {
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: psd_raw as *mut core::ffi::c_void,
                bInheritHandle: false.into(),
            };
            let mut mode = PIPE_ACCESS_DUPLEX;
            if first {
                mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
            }
            unsafe {
                CreateNamedPipeW(
                    &name,
                    mode,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    64 * 1024,
                    64 * 1024,
                    0,
                    Some(&sa),
                )
            }
        };

        let first = create(true);
        if first.is_invalid() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(psd_raw as *mut core::ffi::c_void)));
            }
            return Err(io::Error::other("the browser connection is already taken by another program"));
        }
        let first_raw = first.0 as usize;

        std::thread::spawn(move || {
            let mut next = Some(HANDLE(first_raw as *mut core::ffi::c_void));
            loop {
                let h = match next.take() {
                    Some(h) => h,
                    None => create(false),
                };
                if h.is_invalid() {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    continue;
                }
                let connected = unsafe { ConnectNamedPipe(h, None) }.is_ok()
                    || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
                if !connected {
                    unsafe {
                        let _ = CloseHandle(h);
                    }
                    continue;
                }
                // Only our own ferrokey-host.exe may talk to us.
                let mut pid = 0u32;
                let ok = unsafe { GetNamedPipeClientProcessId(h, &mut pid) }.is_ok()
                    && crate::window::process_exe_path(pid).is_some_and(|p| same_program(p.as_ref(), &expected));
                if !ok {
                    unsafe {
                        let _ = DisconnectNamedPipe(h);
                        let _ = CloseHandle(h);
                    }
                    continue;
                }
                let file = unsafe { File::from_raw_handle(h.0) };
                on_conn(file);
            }
        });
        Ok(())
    }

    /// Tell Helium (and other Chromium browsers) where ferrokey-host.exe is.
    /// Only touches your own user's registry. Safe to run every start.
    pub fn register() -> anyhow::Result<()> {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
        let host = host_exe().ok_or_else(|| anyhow::anyhow!("can't find ferrokey-host.exe"))?;
        if !host.exists() {
            anyhow::bail!("{} is missing", host.display());
        }
        let manifest = host.with_file_name(format!("{HOST_NAME}.json"));
        let content = manifest_json(&host.to_string_lossy());
        if std::fs::read_to_string(&manifest).ok().as_deref() != Some(content.as_str()) {
            std::fs::write(&manifest, &content)?;
        }
        let value: Vec<u16> = manifest.to_string_lossy().encode_utf16().chain(Some(0)).collect();
        // Helium's own key and the Chromium fallback always; other browsers only if you have them.
        let installed = |root: &str| unsafe {
            use windows::Win32::System::Registry::{HKEY, KEY_READ, RegCloseKey, RegOpenKeyExW};
            let mut k = HKEY::default();
            let ok = RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(root), None, KEY_READ, &mut k).is_ok();
            if ok {
                let _ = RegCloseKey(k);
            }
            ok
        };
        for (root, always) in [
            (r"Software\imput\Helium", true),
            (r"Software\Chromium", true),
            (r"Software\Google\Chrome", false),
            (r"Software\BraveSoftware\Brave-Browser", false),
            (r"Software\Microsoft\Edge", false),
        ] {
            if !always && !installed(root) {
                continue;
            }
            let key = HSTRING::from(format!(r"{root}\NativeMessagingHosts\{HOST_NAME}"));
            unsafe {
                let _ = RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    &key,
                    None,
                    REG_SZ.0,
                    Some(value.as_ptr() as *const core::ffi::c_void),
                    (value.len() * 2) as u32,
                );
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};

    pub type Conn = UnixStream;

    fn socket_path() -> PathBuf {
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let user = std::env::var("USER").unwrap_or_default();
        dir.join(format!("ferrokey-browser-{user}.sock"))
    }

    pub fn connect() -> io::Result<Conn> {
        UnixStream::connect(socket_path())
    }

    pub fn listen<F: Fn(Conn) + Send + 'static>(on_conn: F) -> io::Result<()> {
        let path = socket_path();
        if UnixStream::connect(&path).is_ok() {
            return Err(io::Error::other("the browser connection is already taken by another program"));
        }
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                on_conn(s);
            }
        });
        Ok(())
    }

    /// Development helper: register for Chromium/Helium on Linux.
    pub fn register() -> anyhow::Result<()> {
        let host = host_exe().ok_or_else(|| anyhow::anyhow!("can't find ferrokey-host"))?;
        let home = dirs::config_dir().ok_or_else(|| anyhow::anyhow!("no config dir"))?;
        for b in ["chromium", "google-chrome", "net.imput.helium"] {
            let dir = home.join(b).join("NativeMessagingHosts");
            if std::fs::create_dir_all(&dir).is_ok() {
                std::fs::write(dir.join(format!("{HOST_NAME}.json")), manifest_json(&host.to_string_lossy()))?;
            }
        }
        Ok(())
    }
}

pub use imp::*;

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Windows reports a running program's real path, even when it was started through a folder link.
    #[test]
    fn same_program_through_a_folder_link() {
        let dir = std::env::temp_dir().join(format!("fk-test-{}", uuid::Uuid::new_v4()));
        let (real, other, link) = (dir.join("real"), dir.join("other"), dir.join("link"));
        for d in [&real, &other] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("app.exe"), "same bytes").unwrap();
        }
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&real).output().unwrap();
        assert!(made.status.success());

        assert!(same_program(&real.join("app.exe"), &link.join("app.exe")));
        assert!(same_program(&real.join("APP.EXE"), &real.join("app.exe")));
        // A copy somewhere else is not our program, and neither is a missing file.
        assert!(!same_program(&other.join("app.exe"), &link.join("app.exe")));
        assert!(!same_program(&real.join("gone.exe"), &real.join("gone.exe")));

        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(dir);
    }
}
