//! System tray icon and the "Start with Windows" setting (HKCU Run key).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, HWND};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::ui::Shared;

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
pub const RUN_VALUE: &str = "FerroCam";

/// Add or remove `"<FerroCam.exe>" --tray` under HKCU's Run key.
pub fn set_start_with_windows(enabled: bool, value_name: &str) -> windows::core::Result<()> {
    let name = HSTRING::from(value_name);
    unsafe {
        let mut key = HKEY::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
        .ok()?;
        let result = if enabled {
            let current = std::env::current_exe().map_err(|e| {
                windows::core::Error::new(windows::Win32::Foundation::E_FAIL, e.to_string())
            })?;
            let exe = crate::install::launch_target(&crate::install::installed_exe(), &current);
            let cmd: Vec<u16> = format!("\"{}\" --tray", exe.display())
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let bytes = std::slice::from_raw_parts(cmd.as_ptr() as *const u8, cmd.len() * 2);
            RegSetValueExW(key, &name, None, REG_SZ, Some(bytes)).ok()
        } else {
            let e = RegDeleteValueW(key, &name);
            if e == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                e.ok()
            }
        };
        let _ = RegCloseKey(key);
        result
    }
}

pub fn is_start_with_windows(value_name: &str) -> bool {
    let name = HSTRING::from(value_name);
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            &name,
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
    }
    .is_ok()
}

/// The app icon at 32x32, as RGBA.
pub fn icon_rgba() -> (Vec<u8>, u32) {
    decode_icon(include_bytes!("../../../assets/tray.png"))
}

/// A built-in square PNG as RGBA and its side length.
pub fn decode_icon(png: &[u8]) -> (Vec<u8>, u32) {
    let img = image::load_from_memory(png)
        .expect("the built-in icon is a valid PNG")
        .into_rgba8();
    let size = img.width();
    (img.into_raw(), size)
}

/// Bring a hidden or minimized window back. Uses Win32 directly because a
/// hidden eframe window stops processing its own viewport commands.
pub fn show_window(hwnd: isize, ctx: &eframe::egui::Context) {
    unsafe {
        let h = HWND(hwnd as *mut _);
        let _ = ShowWindow(h, SW_SHOW);
        let _ = ShowWindow(h, SW_RESTORE);
        let _ = SetForegroundWindow(h);
    }
    ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Visible(true));
    ctx.request_repaint();
}

/// Showing on screen: not hidden in the tray and not minimized.
pub fn is_window_visible(hwnd: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
    let h = HWND(hwnd as *mut _);
    unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() }
}

/// Hide the window if it is showing (Win32, see `show_window`).
pub fn hide_window(hwnd: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{IsWindowVisible, SW_HIDE};
    unsafe {
        let h = HWND(hwnd as *mut _);
        if IsWindowVisible(h).as_bool() {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

/// The tray icon, and the menu item that mirrors the window's checkbox.
pub struct Tray {
    _icon: TrayIcon,
    follow: CheckMenuItem,
}

impl Tray {
    /// Keep the menu's tick in step with the window.
    pub fn show_following(&self, on: bool) {
        if self.follow.is_checked() != on {
            self.follow.set_checked(on);
        }
    }
}

/// Create the tray icon and route its menu to the window and app.
pub fn create(
    hwnd: isize,
    ctx: eframe::egui::Context,
    shared: Arc<Shared>,
    settings_path: PathBuf,
) -> Option<Tray> {
    let show = MenuItem::new("Show FerroCam", true, None);
    let following = shared.settings().follow_face;
    let follow = CheckMenuItem::new("Follow my face", true, following, None);
    let enabled = is_start_with_windows(RUN_VALUE);
    let autostart = CheckMenuItem::new("Start with Windows", true, enabled, None);
    let quit = MenuItem::new("Quit", true, None);
    let menu = Menu::new();
    menu.append_items(&[
        &show,
        &follow,
        &autostart,
        &PredefinedMenuItem::separator(),
        &quit,
    ])
    .ok()?;
    let (rgba, size) = icon_rgba();
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("FerroCam")
        .with_icon(Icon::from_rgba(rgba, size, size).ok()?)
        .build()
        .ok()?;

    let (show_id, autostart_id, quit_id) =
        (show.id().clone(), autostart.id().clone(), quit.id().clone());
    let follow_id = follow.id().clone();
    let autostart_on = AtomicBool::new(enabled);
    let menu_ctx = ctx.clone();
    let click_shared = shared.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        if e.id == show_id {
            shared.visible.store(true, Ordering::Relaxed);
            show_window(hwnd, &menu_ctx);
        } else if e.id == follow_id {
            if let Ok(mut s) = shared.settings.lock() {
                s.follow_face = !s.follow_face;
            }
            let _ = shared.settings().save(&settings_path);
            menu_ctx.request_repaint();
        } else if e.id == autostart_id {
            let on = !autostart_on.load(Ordering::Relaxed);
            if set_start_with_windows(on, RUN_VALUE).is_ok() {
                autostart_on.store(on, Ordering::Relaxed);
                if let Ok(mut s) = shared.settings.lock() {
                    s.start_with_windows = on;
                }
                let _ = shared.settings().save(&settings_path);
            }
        } else if e.id == quit_id {
            let _ = shared.stop_recording();
            let _ = shared.settings().save(&settings_path);
            std::process::exit(0);
        }
    })));
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = e
        {
            click_shared.visible.store(true, Ordering::Relaxed);
            show_window(hwnd, &ctx);
        }
    }));
    Some(Tray {
        _icon: tray,
        follow,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Cleanup(&'static str);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = set_start_with_windows(false, self.0);
        }
    }

    #[test]
    fn run_key_roundtrip() {
        let _cleanup = Cleanup("FerroCamTest");
        set_start_with_windows(true, "FerroCamTest").unwrap();
        assert!(is_start_with_windows("FerroCamTest"));
        set_start_with_windows(false, "FerroCamTest").unwrap();
        assert!(!is_start_with_windows("FerroCamTest"));
    }

    #[test]
    fn disabling_when_absent_is_fine() {
        set_start_with_windows(false, "FerroCamTestAbsent").unwrap();
    }

    #[test]
    fn icon_is_square_rgba() {
        let window = decode_icon(include_bytes!("../../../assets/icon.png"));
        for ((rgba, size), expected) in [(icon_rgba(), 32), (window, 256)] {
            assert_eq!(size, expected);
            assert_eq!(rgba.len(), (size * size * 4) as usize);
        }
    }
}
