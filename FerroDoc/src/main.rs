// Hide the console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#![allow(clippy::type_complexity)]

mod app;
mod canvas;
mod cli;
mod dialogs;
mod docx;
mod draw;
mod edit;
mod file;
mod fonts;
mod layout;
mod markup;
mod model;
mod page_view;
mod pdf;
#[cfg(windows)]
mod print;
mod recovery;
mod spell;
mod toolbar;
#[cfg(test)]
mod ui_tests;
mod watch;

use std::path::PathBuf;

fn main() -> eframe::Result {
    // `FerroDoc.exe read letter.docx` and the like work without a window.
    if let Some(code) = cli::main() {
        std::process::exit(code);
    }
    // `FerroDoc.exe letter.docx` (also used by "Open with" in Explorer).
    let open = std::env::args_os().nth(1).map(PathBuf::from);

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("Untitled - FerroDoc")
        .with_app_id("ferrodoc")
        .with_inner_size([1060.0, 660.0])
        .with_min_inner_size([480.0, 320.0])
        .with_drag_and_drop(true);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("FerroDoc", options, Box::new(|cc| Ok(Box::new(app::App::new(cc, open)))))
}
