//! Editor font selection. Fonts are read straight from the Windows font
//! folders, so nothing large has to be bundled in the exe.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

pub const BUILTIN_MONO: &str = "Built-in Mono";
pub const BUILTIN_SANS: &str = "Built-in Sans";
pub const EDITOR_FAMILY: &str = "editor";

/// Common Windows fonts and their file names.
const KNOWN: &[(&str, &str)] = &[
    ("Consolas", "consola.ttf"),
    ("Cascadia Mono", "CascadiaMono.ttf"),
    ("Cascadia Code", "CascadiaCode.ttf"),
    ("Courier New", "cour.ttf"),
    ("Lucida Console", "lucon.ttf"),
    ("Segoe UI", "segoeui.ttf"),
    ("Arial", "arial.ttf"),
    ("Calibri", "calibri.ttf"),
    ("Cambria", "cambria.ttc"),
    ("Georgia", "georgia.ttf"),
    ("Times New Roman", "times.ttf"),
    ("Verdana", "verdana.ttf"),
    ("Comic Sans MS", "comic.ttf"),
];

fn font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(win) = std::env::var_os("WINDIR") {
        dirs.push(PathBuf::from(win).join("Fonts"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Microsoft").join("Windows").join("Fonts"));
    }
    dirs
}

fn find_file(file: &str) -> Option<PathBuf> {
    font_dirs().into_iter().map(|d| d.join(file)).find(|p| p.is_file())
}

/// Font names that can be picked on this computer, built-in fonts first.
pub fn available() -> Vec<String> {
    let mut v = vec![BUILTIN_MONO.to_owned(), BUILTIN_SANS.to_owned()];
    v.extend(KNOWN.iter().filter(|(_, f)| find_file(f).is_some()).map(|(n, _)| (*n).to_owned()));
    v
}

/// The default editor font: Consolas, like Notepad, when it is installed.
pub fn default_name() -> String {
    if find_file("consola.ttf").is_some() { "Consolas".to_owned() } else { BUILTIN_MONO.to_owned() }
}

/// Install the chosen font as the `editor` family. `name` is a known font name,
/// a built-in name, or a path to a .ttf/.otf/.ttc file. Returns an error message
/// if the font could not be loaded (the built-in mono font is used instead).
pub fn apply(ctx: &egui::Context, name: &str) -> Result<(), String> {
    let mut defs = FontDefinitions::default();
    let mono = defs.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    let sans = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();

    let mut result = Ok(());
    let family = match name {
        BUILTIN_MONO => mono,
        BUILTIN_SANS => sans,
        _ => {
            let path = KNOWN
                .iter()
                .find(|(n, _)| *n == name)
                .and_then(|(_, f)| find_file(f))
                .unwrap_or_else(|| PathBuf::from(name));
            match std::fs::read(&path) {
                Ok(bytes) => {
                    defs.font_data.insert("editor-font".to_owned(), Arc::new(FontData::from_owned(bytes)));
                    // Fall back to the built-in fonts (and their emoji) for missing glyphs.
                    std::iter::once("editor-font".to_owned()).chain(mono).collect()
                }
                Err(e) => {
                    result = Err(format!("Could not load font \"{name}\": {e}"));
                    mono
                }
            }
        }
    };
    defs.families.insert(FontFamily::Name(EDITOR_FAMILY.into()), family);
    ctx.set_fonts(defs);
    result
}
