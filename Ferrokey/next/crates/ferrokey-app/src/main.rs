//! `ferrokey-gui.exe`: runs in the tray, owns the vault and answers `ferrokey.exe`.
// Not for the tests, or their results wouldn't be shown.
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod connection;
mod startup;

use std::time::Duration;
use std::{env, thread};

use ferrokey_os::tray::{self, TrayEvent};
use ferrokey_os::{gui, pipe};
use ferrokey_service::config::Config;
use ferrokey_service::service::Service;
use ferrokey_service::{identity, server};

use crate::startup::{NAME, cannot_start, tooltip, warning};

/// The tray's icon, made by build.rs.
const ICON_SIZE: u32 = 32;
const ICON: &[u8; (ICON_SIZE * ICON_SIZE * 4) as usize] = include_bytes!(concat!(env!("OUT_DIR"), "/tray.rgba"));

/// How long a save may keep the program from ending.
const PATIENCE: Duration = Duration::from_secs(5);
/// And how long the news of it may.
const ANSWERS: Duration = Duration::from_secs(1);

/// Arguments change nothing: without a window yet, `--tray` is all it does.
fn main() {
    gui::no_output();
    if let Err(why) = run() {
        gui::message_box(NAME, &why);
    }
}

fn run() -> Result<(), String> {
    // The other copy has no window to show yet.
    if !tray::single_instance(&identity::mutex_name(), || {}) {
        return Ok(());
    }
    let dir = identity::data_dir().ok_or_else(|| cannot_start("Windows doesn't say where its settings belong"))?;
    let cfg = Config::load(&dir);
    let warning = warning(cfg.vault_path(&dir))?;

    let cli = env::current_exe().map_err(cannot_start)?.with_file_name("ferrokey.exe");
    let service = server::spawn(Service::new(dir, cfg));
    let answering = service.clone();
    pipe::listen(&identity::pipe_name(), move |conn, caller| connection::answer(&answering, conn, &caller, &cli))
        .map_err(cannot_start)?;
    if let Some(text) = warning {
        // On a thread of its own, because everything already works behind it.
        thread::spawn(move || gui::message_box(NAME, &text));
    }

    let locking = service.clone();
    // Windows calls this, and a panic in it would end the program.
    let on = move |event| match event {
        TrayEvent::Open => {} // there's no window yet
        TrayEvent::Lock | TrayEvent::Quit => locking.lock(),
    };
    let ended = tray::run_tray(ICON.to_vec(), ICON_SIZE, || tooltip(service.unlocked()), on);
    service.lock_and_wait(PATIENCE);
    if let Err(e) = ended {
        gui::message_box(NAME, &format!("Ferrokey has to close: {e}."));
        // Command lines were still answered while that was open.
        service.lock_and_wait(PATIENCE);
    }
    service.wait_for_answers(ANSWERS);
    Ok(())
}
