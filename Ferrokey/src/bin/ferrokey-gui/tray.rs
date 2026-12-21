//! System tray icon, single-instance handling and "start with Windows".

use std::sync::mpsc::Sender;

use crate::agent::Event;

#[cfg(windows)]
mod imp {
    use super::*;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForSingleObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage};
    use windows::core::w;

    pub struct Tray {
        icon: TrayIcon,
        locked_shown: Option<bool>,
    }

    impl Tray {
        pub fn new(tx: Sender<Event>, rgba: Vec<u8>, size: u32) -> anyhow::Result<Self> {
            let menu = Menu::new();
            let open = MenuItem::with_id("open", "Open ferrokey", true, None);
            let lock = MenuItem::with_id("lock", "Lock", true, None);
            let quit = MenuItem::with_id("quit", "Quit", true, None);
            menu.append_items(&[&open, &lock, &PredefinedMenuItem::separator(), &quit])?;

            let icon = TrayIconBuilder::new()
                .with_icon(Icon::from_rgba(rgba, size, size)?)
                .with_tooltip("ferrokey")
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .build()?;

            // Forward tray clicks and menu picks into the app's event channel.
            let tx2 = tx.clone();
            TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
                let open = matches!(
                    e,
                    TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
                        | TrayIconEvent::DoubleClick { .. }
                );
                if open {
                    let _ = tx2.send(Event::Open);
                }
            }));
            let tx = std::sync::Mutex::new(tx);
            MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
                let ev = match e.id.0.as_str() {
                    "open" => Event::Open,
                    "lock" => Event::Lock,
                    "quit" => Event::Quit,
                    _ => return,
                };
                let _ = tx.lock().unwrap().send(ev);
            })));
            Ok(Self { icon, locked_shown: None })
        }

        pub fn update(&mut self, unlocked: bool) {
            if self.locked_shown != Some(!unlocked) {
                let tip = if unlocked { "ferrokey (unlocked)" } else { "ferrokey (locked)" };
                let _ = self.icon.set_tooltip(Some(tip));
                self.locked_shown = Some(!unlocked);
            }
        }

        /// Handle pending Windows messages for the tray icon. Call often.
        pub fn pump(&mut self) {
            let mut msg = MSG::default();
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }

    /// Ask before letting a browser extension in.
    pub fn confirm_pairing(code: &str) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::{
            IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MessageBoxW,
        };
        let text = windows::core::HSTRING::from(format!(
            "The ferrokey browser extension wants to connect.\n\n\
             Pairing code: {code}\n\n\
             Only allow it if the extension shows this same code and you just clicked \"Connect\".\n\n\
             Allow it to fill and save your logins?"
        ));
        let r = unsafe {
            MessageBoxW(
                None,
                &text,
                windows::core::w!("ferrokey"),
                MB_YESNO | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND | MB_DEFBUTTON2,
            )
        };
        r == IDYES
    }

    /// Let the window process bring itself to the front.
    pub fn allow_foreground(pid: u32) {
        use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
        unsafe {
            let _ = AllowSetForegroundWindow(pid);
        }
    }

    /// Returns false if ferrokey is already running; in that case the running
    /// copy is asked to show its window and this one should exit.
    pub fn single_instance(tx: Sender<Event>) -> bool {
        unsafe {
            let _mutex = CreateMutexW(None, true, w!("Local\\ferrokey-instance"));
            if GetLastError() == ERROR_ALREADY_EXISTS {
                if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, w!("Local\\ferrokey-open")) {
                    let _ = SetEvent(ev);
                }
                return false;
            }
            // Keep the mutex for the life of the process.
            std::mem::forget(_mutex);
            if let Ok(ev) = CreateEventW(None, false, false, w!("Local\\ferrokey-open")) {
                let raw = ev.0 as isize;
                std::thread::spawn(move || {
                    let ev = HANDLE(raw as *mut core::ffi::c_void);
                    loop {
                        WaitForSingleObject(ev, INFINITE);
                        if tx.send(Event::Open).is_err() {
                            break;
                        }
                    }
                });
            }
        }
        true
    }

    const RUN_KEY: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const VALUE: windows::core::PCWSTR = w!("ferrokey");

    pub fn autostart_enabled() -> bool {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
        unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE, RRF_RT_REG_SZ, None, None, None).is_ok() }
    }

    pub fn set_autostart(on: bool) -> anyhow::Result<()> {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW};
        unsafe {
            if on {
                let exe = std::env::current_exe()?;
                let cmd = format!("\"{}\" --tray", exe.display());
                let wide: Vec<u16> = cmd.encode_utf16().chain(Some(0)).collect();
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    RUN_KEY,
                    VALUE,
                    REG_SZ.0,
                    Some(wide.as_ptr() as *const core::ffi::c_void),
                    (wide.len() * 2) as u32,
                )
                .ok()?;
            } else {
                let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE);
            }
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub struct Tray;

    impl Tray {
        pub fn new(_tx: Sender<Event>, _rgba: Vec<u8>, _size: u32) -> anyhow::Result<Self> {
            anyhow::bail!("tray is Windows-only for now")
        }
        pub fn update(&mut self, _unlocked: bool) {}
        pub fn pump(&mut self) {}
    }
    pub fn allow_foreground(_pid: u32) {}
    /// Non-Windows builds are for development only.
    pub fn confirm_pairing(code: &str) -> bool {
        eprintln!("pairing request, code {code}");
        std::env::var("FERROKEY_DEV_AUTOPAIR").is_ok_and(|v| v == "1")
    }
    pub fn single_instance(_tx: Sender<Event>) -> bool {
        true
    }
    pub fn autostart_enabled() -> bool {
        false
    }
    pub fn set_autostart(_on: bool) -> anyhow::Result<()> {
        anyhow::bail!("only on Windows")
    }
}

pub use imp::*;
