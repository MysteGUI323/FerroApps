#![cfg_attr(not(test), windows_subsystem = "windows")]
//! FerroCam: a camera app with live flips, rotation, zoom and pan that also
//! feeds Discord through the FerroCam virtual camera.

mod capture;
mod face;
mod follow;
mod idle;
mod install;
mod layout;
mod photo;
mod pipeline;
mod preview;
mod recorder;
mod theme;
mod tray;
mod ui;
mod vcam_link;
mod widgets;
mod window;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Run,
    /// Started by Windows at sign-in: begin hidden in the tray.
    RunHidden,
    Install,
    Uninstall,
}

/// First argument decides the mode; anything unknown just runs the app.
pub fn parse_args(args: &[String]) -> Mode {
    match args.first().map(String::as_str) {
        Some("--install") => Mode::Install,
        Some("--uninstall") => Mode::Uninstall,
        Some("--tray") => Mode::RunHidden,
        _ => Mode::Run,
    }
}

fn settings_path() -> std::path::PathBuf {
    dirs::config_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("FerroCam")
        .join("settings.toml")
}

/// True if another FerroCam window is already running (one frame writer only).
fn already_running() -> bool {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    // Never closed on purpose: the mutex lives as long as the process.
    let handle = unsafe { CreateMutexW(None, false, windows::core::w!("Local\\FerroCamApp")) };
    handle.is_ok() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS
}

/// A second launch brings the running FerroCam window forward instead.
fn show_existing_window() {
    use windows::Win32::UI::WindowsAndMessaging::{
        SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
    };
    unsafe {
        if let Some(h) =
            window::find_running().map(|h| windows::Win32::Foundation::HWND(h as *mut _))
        {
            let _ = ShowWindow(h, SW_SHOW);
            let _ = ShowWindow(h, SW_RESTORE);
            let _ = SetForegroundWindow(h);
        }
    }
}

fn app_icon() -> std::sync::Arc<eframe::egui::IconData> {
    let (rgba, size) = tray::decode_icon(include_bytes!("../../../assets/icon.png"));
    std::sync::Arc::new(eframe::egui::IconData {
        rgba,
        width: size,
        height: size,
    })
}

fn main() {
    // DLLs loaded by bare name come from System32 only: never from the exe's
    // folder (often Downloads) or the current directory. /DEPENDENTLOADFLAG
    // does the same for static imports.
    unsafe {
        use windows::Win32::System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
        };
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        mode @ (Mode::Install | Mode::Uninstall) => {
            // A GUI-subsystem exe has no console of its own; borrow the terminal's.
            use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
            let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
            std::process::exit(install::run(mode))
        }
        mode @ (Mode::Run | Mode::RunHidden) => {
            if already_running() {
                show_existing_window();
                return;
            }
            let options = eframe::NativeOptions {
                viewport: eframe::egui::ViewportBuilder::default()
                    .with_title("FerroCam")
                    .with_inner_size([1120.0, 590.0])
                    .with_min_inner_size(layout::SMALLEST)
                    .with_visible(mode == Mode::Run)
                    .with_icon(app_icon()),
                ..Default::default()
            };
            let path = settings_path();
            let started = eframe::run_native(
                "FerroCam",
                options,
                Box::new(move |cc| {
                    Ok(Box::new(ui::FerroCamApp::new(
                        cc,
                        path,
                        mode == Mode::RunHidden,
                    )))
                }),
            );
            if let Err(e) = started {
                // A GUI app has nowhere else to say this.
                use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
                let text = format!("FerroCam couldn't open its window: {e}");
                unsafe {
                    MessageBoxW(
                        None,
                        &windows::core::HSTRING::from(text),
                        windows::core::w!("FerroCam"),
                        MB_OK | MB_ICONERROR,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_args_modes() {
        assert_eq!(parse_args(&args(&[])), Mode::Run);
        assert_eq!(parse_args(&args(&["--install"])), Mode::Install);
        assert_eq!(parse_args(&args(&["--uninstall"])), Mode::Uninstall);
        assert_eq!(parse_args(&args(&["--bogus"])), Mode::Run);
        assert_eq!(parse_args(&args(&["--tray"])), Mode::RunHidden);
    }
}
