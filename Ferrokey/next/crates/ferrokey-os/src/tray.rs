//! The tray icon, and making sure only one copy runs.

use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{io, thread};

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, IsWindow, KillTimer, MSG, PostQuitMessage, SetTimer, TranslateMessage, WM_TIMER,
};
use windows::core::HSTRING;

use crate::pipe::OnlyYou;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    Open,
    Lock,
    Quit,
}

/// How often the tooltip is asked for, in milliseconds.
const TOOLTIP_EVERY: u32 = 1000;
/// How long to look after the icon. At sign-in, Windows may not take icons yet, and nobody says so.
const SETTLING: Duration = Duration::from_secs(30);

/// False if another copy runs; that one is asked to call its `on_open`, and this one should exit.
pub fn single_instance(name: &str, on_open: impl Fn() + Send + 'static) -> bool {
    // One object says both "a copy runs" and "please open", so no request can fall in between.
    let name = HSTRING::from(name);
    let made = OnlyYou::new().and_then(|access| unsafe {
        let attributes = access.attributes();
        let event = CreateEventW(Some(&attributes), false, false, &name)?;
        let existed = GetLastError() == ERROR_ALREADY_EXISTS;
        Ok((OwnedHandle::from_raw_handle(event.0), existed))
    });
    match made {
        Ok((event, true)) => {
            let _ = unsafe { SetEvent(HANDLE(event.as_raw_handle())) };
            false
        }
        Ok((event, false)) => {
            // Never closed, so the name stays taken as long as this program runs.
            let event = event.into_raw_handle() as usize;
            thread::spawn(move || {
                while unsafe { WaitForSingleObject(HANDLE(event as _), INFINITE) } == WAIT_OBJECT_0 {
                    on_open();
                }
            });
            true
        }
        // It's there, but out of reach.
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED.0 as i32) => false,
        // Nobody can say. The pipe's name still can't be taken twice.
        Err(_) => true,
    }
}

/// Show the icon until the user picks Quit. `on` hears about that too, and everything runs on the calling thread.
/// Also ends if something closes the icon's hidden window: no icon and no Quit would be left.
/// Only once per program: tray-icon keeps the first `on` it gets.
pub fn run_tray(
    icon_rgba: Vec<u8>,
    size: u32,
    tooltip: impl Fn() -> String,
    on: impl Fn(TrayEvent) + Send + Sync + 'static,
) -> io::Result<()> {
    let menu = Menu::new();
    let lock = MenuItem::with_id("lock", "Lock", true, None);
    let quit = MenuItem::with_id("quit", "Quit", true, None);
    menu.append_items(&[&lock, &PredefinedMenuItem::separator(), &quit]).map_err(io::Error::other)?;

    let on = Arc::new(on);
    let on_click = on.clone();
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if opens(&e) {
            on_click(TrayEvent::Open);
        }
    }));
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        let Some(event) = picked(&e.id.0) else { return };
        on(event);
        if event == TrayEvent::Quit {
            unsafe { PostQuitMessage(0) };
        }
    })));

    let image = Icon::from_rgba(icon_rgba, size, size).map_err(io::Error::other)?;
    // It puts itself back when Explorer restarts, with the last tooltip it took.
    let build = |tip: &str| {
        TrayIconBuilder::new()
            .with_icon(image.clone())
            .with_tooltip(tip)
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .build()
            .map_err(io::Error::other)
    };
    let started = Instant::now();
    let mut shown = tooltip();
    let mut icon = build(&shown)?;

    let timer = unsafe { SetTimer(None, 0, TOOLTIP_EVERY, None) };
    if timer == 0 {
        return Err(io::Error::last_os_error());
    }
    let ended = pump(|msg| {
        if msg.hwnd.0.is_null() && msg.message == WM_TIMER && msg.wParam.0 == timer {
            // It stays when Explorer restarts.
            if !unsafe { IsWindow(Some(HWND(icon.window_handle()))) }.as_bool() {
                unsafe { PostQuitMessage(0) };
                return;
            }
            // Not `rect()`: it's also None for an icon that's there but behind the arrow.
            let exists = || icon.set_tooltip(Some(&shown)).is_ok();
            if make_again(started.elapsed(), exists)
                && let Ok(new) = build(&shown)
            {
                icon = new;
            }
            refresh(&mut shown, tooltip(), |tip| icon.set_tooltip(Some(tip)).is_ok());
        }
    });
    let _ = unsafe { KillTimer(None, timer) };
    ended
}

/// Handle this thread's Windows messages until it's told to quit. Sleeps while there are none.
fn pump(mut each: impl FnMut(&MSG)) -> io::Result<()> {
    let mut msg = MSG::default();
    loop {
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            0 => return Ok(()),
            -1 => return Err(io::Error::last_os_error()),
            _ => {}
        }
        each(&msg);
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Should the icon be made again? `exists` asks Windows whether it has it.
fn make_again(running_for: Duration, exists: impl FnOnce() -> bool) -> bool {
    running_for < SETTLING && !exists()
}

/// `set` only what's new. If it fails, as it does while Explorer restarts, the next call tries again.
fn refresh(shown: &mut String, now: String, set: impl FnOnce(&str) -> bool) {
    if *shown != now && set(&now) {
        *shown = now;
    }
}

fn opens(e: &TrayIconEvent) -> bool {
    matches!(
        e,
        TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
            | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. }
    )
}

fn picked(id: &str) -> Option<TrayEvent> {
    match id {
        "lock" => Some(TrayEvent::Lock),
        "quit" => Some(TrayEvent::Quit),
        _ => None,
    }
}

/// `run_tray` isn't called here, as it would show an icon.
#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use tray_icon::{Rect, TrayIconId, dpi::PhysicalPosition};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::core::w;

    use super::*;

    #[test]
    fn the_second_copy_wakes_the_first() {
        let names = [(); 2].map(|()| format!("ferrokey-test-{}", uuid::Uuid::new_v4()));
        let (tell, told) = mpsc::channel();
        let first = tell.clone();
        assert!(single_instance(&names[0], move || first.send("first").unwrap()));
        let other = tell.clone();
        assert!(single_instance(&names[1], move || other.send("other").unwrap()));
        assert!(told.recv_timeout(Duration::from_millis(100)).is_err());
        for _ in 0..3 {
            let second = tell.clone();
            assert!(!single_instance(&names[0], move || second.send("second").unwrap()));
            assert_eq!(told.recv_timeout(Duration::from_secs(20)), Ok("first"));
        }
        assert!(told.recv_timeout(Duration::from_millis(100)).is_err());
    }

    /// As when the other copy belongs to someone with more rights.
    #[test]
    fn a_copy_out_of_reach_still_counts() {
        let name = format!("ferrokey-test-{}", uuid::Uuid::new_v4());
        let mut nobody = PSECURITY_DESCRIPTOR::default();
        let _held = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(w!("D:P"), SDDL_REVISION_1, &mut nobody, None)
                .unwrap();
            let access = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: nobody.0,
                bInheritHandle: false.into(),
            };
            CreateEventW(Some(&access), false, false, &HSTRING::from(&name)).unwrap()
        };
        assert!(!single_instance(&name, || {}));
    }

    #[test]
    fn the_tooltip_is_set_only_when_it_changes() {
        let mut shown = "locked".to_string();
        refresh(&mut shown, "locked".into(), |_| panic!("nothing changed"));
        // Not taken, so it's tried again.
        refresh(&mut shown, "unlocked".into(), |_| false);
        assert_eq!(shown, "locked");
        refresh(&mut shown, "unlocked".into(), |tip| tip == "unlocked");
        assert_eq!(shown, "unlocked");
        refresh(&mut shown, "unlocked".into(), |_| panic!("nothing changed"));
    }

    #[test]
    fn a_left_click_or_double_click_opens() {
        let (id, position, rect) = (TrayIconId::new("x"), PhysicalPosition::new(0.0, 0.0), Rect::default());
        let click =
            |button, button_state| TrayIconEvent::Click { id: id.clone(), position, rect, button, button_state };
        assert!(opens(&click(MouseButton::Left, MouseButtonState::Up)));
        assert!(!opens(&click(MouseButton::Left, MouseButtonState::Down)));
        assert!(!opens(&click(MouseButton::Right, MouseButtonState::Up)));
        let double = |button| TrayIconEvent::DoubleClick { id: id.clone(), position, rect, button };
        assert!(opens(&double(MouseButton::Left)));
        assert!(!opens(&double(MouseButton::Right)) && !opens(&double(MouseButton::Middle)));
        assert!(!opens(&TrayIconEvent::Enter { id: id.clone(), position, rect }));
    }

    /// Windows may not be ready for icons yet when the user has just signed in.
    #[test]
    fn a_missing_icon_is_made_again_at_first() {
        let after = Duration::from_secs;
        for early in [after(1), after(29)] {
            assert!(make_again(early, || false) && !make_again(early, || true));
        }
        for late in [after(30), after(3600)] {
            assert!(!make_again(late, || panic!("Windows is asked for nothing")));
        }
    }

    #[test]
    fn the_menu_locks_and_quits() {
        assert_eq!(["lock", "quit", "x"].map(picked), [Some(TrayEvent::Lock), Some(TrayEvent::Quit), None]);
    }

    /// The timer's messages reach the loop, and it ends when told to.
    #[test]
    fn the_loop_wakes_for_the_timer_and_ends_on_quit() {
        let timer = unsafe { SetTimer(None, 0, 10, None) };
        let mut ticks = 0;
        pump(|msg| {
            if msg.message == WM_TIMER && msg.wParam.0 == timer {
                ticks += 1;
            }
            if ticks == 3 {
                unsafe { PostQuitMessage(0) };
            }
        })
        .unwrap();
        assert!(ticks >= 3);
        unsafe { KillTimer(None, timer) }.unwrap();
    }
}
