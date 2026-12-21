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
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HRESULT, HSTRING, PCSTR, w};

use crate::Mode;

const MF_VERSION: u32 = (0x0002 << 16) | 0x0070;
const ERROR_CANCELLED: i32 = 1223;

/// A known folder from the shell, never from environment variables (which
/// whoever starts the elevated process could point anywhere).
fn known_folder(id: &windows::core::GUID, fallback: &str) -> PathBuf {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        match SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) {
            Ok(p) => {
                let path = p.to_string().map(PathBuf::from);
                CoTaskMemFree(Some(p.0 as *const c_void));
                path.unwrap_or_else(|_| PathBuf::from(fallback))
            }
            Err(_) => PathBuf::from(fallback),
        }
    }
}

pub fn install_dir() -> PathBuf {
    known_folder(
        &windows::Win32::UI::Shell::FOLDERID_ProgramFiles,
        r"C:\Program Files",
    )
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
    known_folder(
        &windows::Win32::UI::Shell::FOLDERID_CommonPrograms,
        r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs",
    )
    .join("FerroCam.lnk")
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

/// Run `--install` or `--uninstall`, elevating first if needed. Returns the exit code.
pub fn run(mode: Mode) -> i32 {
    let arg = if mode == Mode::Uninstall {
        "--uninstall"
    } else {
        "--install"
    };
    if !is_elevated() {
        // The elevated copy shows its own result; per-user settings are
        // updated here, in this user's registry hive.
        let code = relaunch_elevated(arg);
        if code == 0 {
            per_user(mode);
        }
        return code;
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
    if code == 0 {
        per_user(mode);
    }
    println!("{text}");
    show_message(&text, code != 0);
    code
}

/// Per-user part: "Start with Windows" follows the installed copy, or goes away.
fn per_user(mode: Mode) {
    use crate::tray::{RUN_VALUE, is_start_with_windows, set_start_with_windows};
    if mode == Mode::Uninstall {
        let _ = set_start_with_windows(false, RUN_VALUE);
    } else if is_start_with_windows(RUN_VALUE) {
        let _ = set_start_with_windows(true, RUN_VALUE);
    }
}

fn show_message(text: &str, error: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MessageBoxW,
    };
    let icon = if error {
        MB_ICONERROR
    } else {
        MB_ICONINFORMATION
    };
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("FerroCam"), MB_OK | icon);
    }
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
        let text = format!("FerroCam {arg}: administrator permission was declined.");
        println!("{text}");
        show_message(&text, true);
        return ERROR_CANCELLED;
    }
    let mut code = 1u32;
    unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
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
    let dll_aside = replace_file(&src, &dst)? == Replaced::MovedAside;
    // The app itself, so the Start menu and Start with Windows have a stable path.
    let exe_dst = installed_exe();
    replace_file(&exe, &exe_dst)?;
    call_export(&dst, b"DllRegisterServer\0")?;
    with_virtual_camera(|cam| unsafe { cam.Start(None) })
        .map_err(|e| format!("create virtual camera: {e}"))?;
    let mut notes = Vec::new();
    if let Err(e) = create_shortcut(&start_menu_shortcut(), &exe_dst) {
        notes.push(format!("Start menu shortcut not created: {e}"));
    }
    let mut msg = format!(
        "FerroCam installed to {}: camera registered, Start menu shortcut added.",
        install_dir().display()
    );
    for n in notes {
        msg.push_str(&format!(" ({n})"));
    }
    if dll_aside {
        msg.push_str(" Restart Windows so Discord gets the new camera version.");
    }
    Ok(msg)
}

fn uninstall() -> Result<String, String> {
    let mut notes = Vec::new();
    if let Err(e) = with_virtual_camera(|cam| unsafe { cam.Remove() }) {
        notes.push(format!("virtual camera removal: {e}"));
    }
    let dll = installed_dll();
    if dll.exists()
        && let Err(e) = call_export(&dll, b"DllUnregisterServer\0")
    {
        notes.push(e);
    }
    let _ = fs::remove_file(start_menu_shortcut());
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Replaced {
    Copied,
    /// `dst` was in use, so it was renamed and deleted at the next restart.
    MovedAside,
}

/// Copy `src` over `dst`. If Frame Server still has `dst` loaded, move it aside
/// (allowed for a loaded DLL) and delete the old copy after the next restart.
fn replace_file(src: &Path, dst: &Path) -> Result<Replaced, String> {
    if same_path(src, dst) {
        return Ok(Replaced::Copied); // e.g. --install run from the installed copy
    }
    if fs::copy(src, dst).is_ok() {
        return Ok(Replaced::Copied);
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let aside = aside_path(dst, stamp);
    fs::rename(dst, &aside).map_err(|e| format!("replace {}: {e}", dst.display()))?;
    match fs::copy(src, dst) {
        Ok(_) => {
            delete_on_reboot(&aside);
            Ok(Replaced::MovedAside)
        }
        Err(e) => {
            // Never leave the installed copy missing.
            let _ = fs::remove_file(dst);
            let _ = fs::rename(&aside, dst);
            Err(format!("copy to {}: {e}", dst.display()))
        }
    }
}

fn aside_path(dst: &Path, stamp: u64) -> PathBuf {
    let ext = dst.extension().and_then(|e| e.to_str()).unwrap_or("bin");
    dst.with_extension(format!("{ext}.old{stamp}"))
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
    for p in reboot_delete_list(path) {
        let _ = unsafe {
            MoveFileExW(
                &HSTRING::from(p.as_os_str()),
                None,
                MOVEFILE_DELAY_UNTIL_REBOOT,
            )
        };
    }
}

/// Everything under `path`, children before their folder. Links and
/// junctions are listed themselves but never followed, so a planted link
/// can't send files outside the folder to the delete list.
fn reboot_delete_list(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let is_real_dir =
        fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink());
    if is_real_dir && let Ok(entries) = fs::read_dir(path) {
        for e in entries.flatten() {
            out.extend(reboot_delete_list(&e.path()));
        }
    }
    out.push(path.to_path_buf());
    out
}

/// Load the DLL and call one of its exported registration functions.
fn call_export(dll: &Path, name: &[u8]) -> Result<(), String> {
    unsafe {
        // Its own folder and System32 only: no current-directory or PATH lookups.
        let module = LoadLibraryExW(
            &HSTRING::from(dll.as_os_str()),
            None,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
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
    fn install_dir_ignores_environment_overrides() {
        let tmp = tempfile::tempdir().unwrap();
        let saved: Vec<_> = ["ProgramW6432", "ProgramFiles", "ProgramData"]
            .iter()
            .map(|k| (*k, std::env::var_os(k)))
            .collect();
        // SAFETY: test-only; restored below.
        unsafe {
            for (k, _) in &saved {
                std::env::set_var(k, tmp.path());
            }
        }
        let (dir, lnk) = (install_dir(), start_menu_shortcut());
        unsafe {
            for (k, v) in &saved {
                match v {
                    Some(v) => std::env::set_var(k, v),
                    None => std::env::remove_var(k),
                }
            }
        }
        assert!(
            !dir.starts_with(tmp.path()),
            "install dir followed the environment: {dir:?}"
        );
        assert!(
            !lnk.starts_with(tmp.path()),
            "shortcut followed the environment: {lnk:?}"
        );
    }

    #[test]
    fn replacing_a_file_with_itself_keeps_it() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("FerroCam.exe");
        std::fs::write(&f, b"app").unwrap();
        assert_eq!(replace_file(&f, &f), Ok(Replaced::Copied));
        assert_eq!(std::fs::read(&f).unwrap(), b"app");
    }

    #[test]
    fn replace_overwrites_an_unlocked_file() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("new.dll"), tmp.path().join("old.dll"));
        std::fs::write(&src, b"new").unwrap();
        std::fs::write(&dst, b"old").unwrap();
        assert_eq!(replace_file(&src, &dst), Ok(Replaced::Copied));
        assert_eq!(std::fs::read(&dst).unwrap(), b"new");
    }

    #[test]
    fn a_file_in_use_is_moved_aside_and_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("new.dll"), tmp.path().join("cam.dll"));
        std::fs::write(&src, b"new").unwrap();
        std::fs::write(&dst, b"old").unwrap();
        // Like Frame Server holding the DLL: no writes, but renames allowed.
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_DELETE: u32 = 4;
        let _held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(&dst)
            .unwrap();
        assert_eq!(replace_file(&src, &dst), Ok(Replaced::MovedAside));
        assert_eq!(std::fs::read(&dst).unwrap(), b"new");
        let asides: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("cam.dll.old"))
            .collect();
        assert_eq!(asides.len(), 1);
    }

    #[test]
    fn a_failed_replacement_puts_the_old_file_back() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (
            tmp.path().join("missing-src.dll"),
            tmp.path().join("cam.dll"),
        );
        std::fs::write(&dst, b"old").unwrap();
        let _held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1 | 4)
            .open(&dst)
            .unwrap();
        assert!(replace_file(&src, &dst).is_err());
        assert_eq!(
            std::fs::read(&dst).unwrap(),
            b"old",
            "the installed copy was lost"
        );
    }

    #[test]
    fn aside_name_keeps_the_extension() {
        let p = aside_path(Path::new(r"C:\x\ferrocam_vcam.dll"), 123);
        assert_eq!(p, PathBuf::from(r"C:\x\ferrocam_vcam.dll.old123"));
    }

    #[test]
    fn reboot_delete_does_not_follow_junctions() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("precious.txt"), b"keep").unwrap();
        let dir = tmp.path().join("FerroCam");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a.dll"), b"x").unwrap();
        let junction = dir.join("link");
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "mklink /J failed");
        let list = reboot_delete_list(&dir);
        assert!(list.contains(&dir.join("a.dll")));
        assert!(list.contains(&junction), "the junction itself is removed");
        assert!(
            !list.iter().any(|p| p.ends_with("precious.txt")),
            "followed the junction: {list:?}"
        );
        assert_eq!(list.last(), Some(&dir), "children come before the folder");
    }

    #[test]
    fn dll_lives_in_install_dir() {
        assert_eq!(installed_dll(), install_dir().join("ferrocam_vcam.dll"));
    }
}
