// Hide the console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod document;
mod editing;
mod fonts;

use std::path::PathBuf;

fn main() -> eframe::Result {
    // `ferronote.exe somefile.txt` (also used by "Open with" in Explorer).
    let open_path = std::env::args_os().nth(1).map(PathBuf::from);

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("Untitled - Ferronote")
        .with_app_id("ferronote")
        .with_inner_size([960.0, 680.0])
        .with_min_inner_size([360.0, 240.0])
        .with_drag_and_drop(true);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")) {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("Ferronote", options, Box::new(|cc| Ok(Box::new(app::NoteApp::new(cc, open_path)))))
}
