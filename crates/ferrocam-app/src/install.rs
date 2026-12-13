//! `--install` / `--uninstall`: copy and register the virtual camera DLL and
//! create (or remove) the system-wide FerroCam virtual camera. Needs admin; a
//! normal launch relaunches itself through UAC.

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};

use ferrocam_core::{VCAM_CLSID_STR, VCAM_FRIENDLY_NAME};
use windows::Win32::Foundation::{CloseHandle, FreeLibrary, HANDLE};
use windows::Win32::Media::MediaFoundation::{
    MFCreateVirtualCamera, MFSTARTUP_FULL, MFShutdown, MFStartup, MFVirtualCameraAccess_AllUsers,
    MFVirtualCameraLifetime_System, MFVirtualCameraType_SoftwareCameraSource,
};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HRESULT, HSTRING, PCSTR, w};

use crate::Mode;

const MF_VERSION: u32 = (0x0002 << 16) | 0x0070;
const ERROR_CANCELLED: i32 = 1223;

pub fn install_dir() -> PathBuf {
    std::env::var_os("ProgramW6432")
        .or_else(|| std::env::var_os("ProgramFiles"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
        .join("FerroCam")
}

pub fn installed_dll() -> PathBuf {
    install_dir().join("ferrocam_vcam.dll")
}

pub fn installed_exe() -> PathBuf {
    install_dir().join("FerroCam.exe")
}

/// The all-users Start menu shortcut.
pub fn start_menu_shortcut() -> PathBuf {
    std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join(r"Microsoft\Windows\Start Menu\Programs\FerroCam.lnk")
}

/// What "Start with Windows" should launch: the installed copy once it
/// exists, else the exe that is running now.
pub fn launch_target(installed: &Path, current: &Path) -> PathBuf {
    if installed.exists() {
        installed.to_path_buf()
    } else {
        current.to_path_buf()
    }
}

fn log_path() -> PathBuf {
    std::env::temp_dir().join("FerroCam-install.log")
}

/// Run `--install` or `--uninstall`, elevating first if needed. Returns the exit code.
pub fn run(mode: Mode) -> i32 {
    let arg = if mode == Mode::Uninstall {
        "--uninstall"
    } else {
        "--install"
    };
    if !is_elevated() {
        return relaunch_elevated(arg);
    }
    let result = if mode == Mode::Uninstall {
        uninstall()
    } else {
        install()
    };
    let (code, text) = match result {
        Ok(msg) => (0, msg),
        Err(msg) => (1, format!("FerroCam {arg} failed: {msg}")),
    };
    let _ = fs::write(log_path(), &text);
    println!("{text}");
    code
}

fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut c_void),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

fn relaunch_elevated(arg: &str) -> i32 {
    let Ok(exe) = std::env::current_exe() else {
        return 1;
    };
    let _ = fs::remove_file(log_path());
    let file = HSTRING::from(exe.as_os_str());
    let params = HSTRING::from(arg);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: windows::core::PCWSTR(file.as_ptr()),
        lpParameters: windows::core::PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    if unsafe { ShellExecuteExW(&mut info) }.is_err() {
        println!("FerroCam {arg}: administrator permission was declined.");
        return ERROR_CANCELLED;
    }
    let mut code = 1u32;
    unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
    }
    if let Ok(text) = fs::read_to_string(log_path()) {
        println!("{text}");
    }
    code as i32
}

fn install() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let src = exe.with_file_name("ferrocam_vcam.dll");
    if !src.exists() {
        return Err(format!("{} not found next to FerroCam.exe", src.display()));
    }
    fs::create_dir_all(install_dir())
        .map_err(|e| format!("create {}: {e}", install_dir().display()))?;
    let dst = installed_dll();
    replace_file(&src, &dst)?;
    // The app itself, so the Start menu and Start with Windows have a stable path.
    let exe_dst = installed_exe();
    if !same_path(&exe, &exe_dst) {
        replace_file(&exe, &exe_dst)?;
    }
    call_export(&dst, b"DllRegisterServer\0")?;
    with_virtual_camera(|cam| unsafe { cam.Start(None) })
        .map_err(|e| format!("create virtual camera: {e}"))?;
    let mut notes = Vec::new();
    if let Err(e) = create_shortcut(&start_menu_shortcut(), &exe_dst) {
        notes.push(format!("Start menu shortcut not created: {e}"));
    }
    // An existing Start with Windows entry now points at the installed copy.
    if crate::tray::is_start_with_windows(crate::tray::RUN_VALUE) {
        let _ = crate::tray::set_start_with_windows(true, crate::tray::RUN_VALUE);
    }
    let mut msg = format!(
        "FerroCam installed to {}: camera registered, Start menu shortcut added.",
        install_dir().display()
    );
    for n in notes {
        msg.push_str(&format!(" ({n})"));
    }
    Ok(msg)
}

fn uninstall() -> Result<String, String> {
    let mut notes = Vec::new();
    if let Err(e) = with_virtual_camera(|cam| unsafe { cam.Remove() }) {
        notes.push(format!("virtual camera removal: {e}"));
    }
    let dll = installed_dll();
    if dll.exists() {
        if let Err(e) = call_export(&dll, b"DllUnregisterServer\0") {
            notes.push(e);
        }
    }
    let _ = fs::remove_file(start_menu_shortcut());
    let _ = crate::tray::set_start_with_windows(false, crate::tray::RUN_VALUE);
    let dir = install_dir();
    if dir.exists() && fs::remove_dir_all(&dir).is_err() {
        delete_on_reboot(&dir);
        notes.push(format!(
            "{} is in use and will be removed after a restart",
            dir.display()
        ));
    }
    Ok(if notes.is_empty() {
        "FerroCam uninstalled.".into()
    } else {
        format!("FerroCam uninstalled ({}).", notes.join("; "))
    })
}

/// Copy `src` over `dst`. If Frame Server still has `dst` loaded, move it aside
/// (allowed for a loaded DLL) and delete the old copy after the next restart.
fn replace_file(src: &Path, dst: &Path) -> Result<(), String> {
    if fs::copy(src, dst).is_ok() {
        return Ok(());
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let ext = dst.extension().and_then(|e| e.to_str()).unwrap_or("bin");
    let aside = dst.with_extension(format!("{ext}.old{stamp}"));
    fs::rename(dst, &aside).map_err(|e| format!("replace {}: {e}", dst.display()))?;
    delete_on_reboot(&aside);
    fs::copy(src, dst)
        .map(|_| ())
        .map_err(|e| format!("copy to {}: {e}", dst.display()))
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Create a .lnk at `lnk` pointing to `target` (shell COM objects want STA, so
/// this runs on its own thread).
fn create_shortcut(lnk: &Path, target: &Path) -> Result<(), String> {
    let (lnk, target) = (lnk.to_path_buf(), target.to_path_buf());
    std::thread::spawn(move || -> windows::core::Result<()> {
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, IPersistFile,
        };
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
        use windows::core::Interface;
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let result = (|| {
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                link.SetPath(&HSTRING::from(target.as_os_str()))?;
                if let Some(dir) = target.parent() {
                    link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
                }
                link.SetDescription(w!("FerroCam camera"))?;
                link.cast::<IPersistFile>()?
                    .Save(&HSTRING::from(lnk.as_os_str()), true)
            })();
            CoUninitialize();
            result
        }
    })
    .join()
    .map_err(|_| "shortcut thread panicked".to_string())?
    .map_err(|e| e.message())
}

fn delete_on_reboot(path: &Path) {
    if path.is_dir() {
        if let Ok(entries) = fs::read_dir(path) {
            for e in entries.flatten() {
                delete_on_reboot(&e.path());
            }
        }
    }
    let _ = unsafe {
        MoveFileExW(
            &HSTRING::from(path.as_os_str()),
            None,
            MOVEFILE_DELAY_UNTIL_REBOOT,
        )
    };
}

/// Load the DLL and call one of its exported registration functions.
fn call_export(dll: &Path, name: &[u8]) -> Result<(), String> {
    unsafe {
        let module = LoadLibraryW(&HSTRING::from(dll.as_os_str()))
            .map_err(|e| format!("load {}: {e}", dll.display()))?;
        let result = match GetProcAddress(module, PCSTR(name.as_ptr())) {
            Some(f) => {
                let f: extern "system" fn() -> HRESULT = std::mem::transmute(f);
                f().ok().map_err(|e| {
                    format!("{}: {e}", String::from_utf8_lossy(&name[..name.len() - 1]))
                })
            }
            None => Err("export missing".into()),
        };
        let _ = FreeLibrary(module);
        result
    }
}

fn with_virtual_camera(
    f: impl FnOnce(
        &windows::Win32::Media::MediaFoundation::IMFVirtualCamera,
    ) -> windows::core::Result<()>,
) -> windows::core::Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let result = (|| {
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            let cam = MFCreateVirtualCamera(
                MFVirtualCameraType_SoftwareCameraSource,
                MFVirtualCameraLifetime_System,
                MFVirtualCameraAccess_AllUsers,
                &HSTRING::from(VCAM_FRIENDLY_NAME),
                &HSTRING::from(VCAM_CLSID_STR),
                None,
            );
            let r = cam.and_then(|cam| f(&cam));
            let _ = MFShutdown();
            r
        })();
        CoUninitialize();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_dir_is_under_program_files() {
        let dir = install_dir();
        assert!(dir.ends_with("FerroCam"), "{dir:?}");
        assert!(
            dir.to_string_lossy()
                .to_lowercase()
                .contains("program files"),
            "{dir:?}"
        );
    }

    #[test]
    fn exe_lives_in_install_dir() {
        assert_eq!(installed_exe(), install_dir().join("FerroCam.exe"));
    }

    #[test]
    fn shortcut_is_in_the_all_users_start_menu() {
        let p = start_menu_shortcut().to_string_lossy().to_lowercase();
        assert!(
            p.ends_with("\\microsoft\\windows\\start menu\\programs\\ferrocam.lnk"),
            "{p}"
        );
    }

    #[test]
    fn autostart_prefers_installed_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let installed = tmp.path().join("FerroCam.exe");
        let dev = tmp.path().join("dev.exe");
        assert_eq!(launch_target(&installed, &dev), dev, "not installed yet");
        std::fs::write(&installed, b"x").unwrap();
        assert_eq!(launch_target(&installed, &dev), installed);
    }

    #[test]
    fn dll_lives_in_install_dir() {
        assert_eq!(installed_dll(), install_dir().join("ferrocam_vcam.dll"));
    }
}
