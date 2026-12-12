#![cfg_attr(not(test), windows_subsystem = "windows")]
//! FerroCam: a camera app with live flips, rotation, zoom and pan that also
//! feeds Discord through the FerroCam virtual camera.

mod capture;
mod install;
mod photo;
mod pipeline;
mod recorder;
mod ui;
mod vcam_link;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Run,
    Install,
    Uninstall,
}

/// First argument decides the mode; anything unknown just runs the app.
pub fn parse_args(args: &[String]) -> Mode {
    match args.first().map(String::as_str) {
        Some("--install") => Mode::Install,
        Some("--uninstall") => Mode::Uninstall,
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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        mode @ (Mode::Install | Mode::Uninstall) => {
            // A GUI-subsystem exe has no console of its own; borrow the terminal's.
            use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
            let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
            std::process::exit(install::run(mode))
        }
        Mode::Run => {
            if already_running() {
                return;
            }
            let options = eframe::NativeOptions {
                viewport: eframe::egui::ViewportBuilder::default()
                    .with_title("FerroCam")
                    .with_inner_size([1100.0, 680.0]),
                ..Default::default()
            };
            let path = settings_path();
            let _ = eframe::run_native(
                "FerroCam",
                options,
                Box::new(move |cc| Ok(Box::new(ui::FerroCamApp::new(cc, path)))),
            );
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
    }
}
