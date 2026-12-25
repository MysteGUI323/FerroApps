//! The FerroDoc window: files, menus, shortcuts, status bar and settings.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Button, CentralPanel, Color32, Frame, Key, KeyboardShortcut, MenuBar, Modifiers, Panel, Slider,
    ThemePreference, ViewportCommand,
};
use serde::{Deserialize, Serialize};

use crate::canvas::Atlas;
use crate::dialogs::{Dialog, FindState, SpellBar};
use crate::edit::{Editor, Fragment};
use crate::file;
use crate::fonts::Fonts;
use crate::layout::{Cache, Layout, layout};
use crate::model::*;
use crate::page_view::{View, editor_id};
use crate::pdf;
use crate::recovery::{self, Found, Info, Recovery};
use crate::spell::Speller;
use crate::watch::{Version, Watch};

pub const APP_NAME: &str = "FerroDoc";
pub const ACCENT: Color32 = Color32::from_rgb(0xE8, 0x78, 0x28);
const MAX_RECENT: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    System,
    Light,
    Dark,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub zoom: f32,
    pub theme: Theme,
    pub recent: Vec<PathBuf>,
    /// "- " and "1. " start lists.
    pub auto_lists: bool,
    pub match_case: bool,
    /// Underline misspelled words.
    pub spelling: bool,
    /// Language tag for spell check; empty for the language of Windows.
    pub language: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            zoom: 100.0,
            theme: Theme::System,
            recent: Vec::new(),
            auto_lists: true,
            match_case: false,
            spelling: true,
            language: String::new(),
        }
    }
}

/// Actions that replace the current document, so they ask to save first.
#[derive(Clone)]
pub enum Pending {
    New,
    OpenDialog,
    OpenPath(PathBuf),
    Exit,
}

pub struct App {
    pub ctx: egui::Context,
    pub s: Settings,
    pub ed: Editor,
    pub fonts: Fonts,
    pub font_names: Vec<String>,
    pub font_filter: String,
    pub size_text: String,
    cache: Cache,
    pub layout: Layout,
    /// Revision the layout was made from.
    laid: Option<u64>,
    pub atlas: Atlas,
    pub view: View,
    pub find: FindState,
    pub speller: Speller,
    pub spell_bar: SpellBar,
    pub dialog: Dialog,
    clip: Option<Fragment>,

    path: Option<PathBuf>,
    /// Name to suggest when there is no path to save to.
    name: Option<String>,
    /// Content of the opened file that FerroDoc can't keep, and whether the user accepted that.
    pub lost: Vec<String>,
    lost_ok: bool,
    pub show_lost: bool,
    /// Revision that is on disk; `None` if nothing is, although there is content (recovered work).
    saved: Option<u64>,
    after_save: Option<Pending>,
    watch: Watch,
    /// Another program changed the file, and that version isn't loaded.
    pub outside: bool,
    /// ... because it can't be opened.
    unreadable: bool,
    recovery: Option<Recovery>,
    pub found: Vec<Found>,
    allow_close: bool,
    title: String,
    words: (Option<u64>, usize),
    hwnd: isize,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, open: Option<PathBuf>) -> Self {
        let s = cc.storage.and_then(|st| eframe::get_value(st, eframe::APP_KEY)).unwrap_or_default();
        let mut app = Self::build(cc.egui_ctx.clone(), s, recovery::folder());
        app.hwnd = hwnd(cc);
        if let Some(p) = open {
            app.open_path(&p);
        }
        app
    }

    pub fn build(ctx: egui::Context, s: Settings, dir: Option<PathBuf>) -> Self {
        // Ctrl +/- belongs to the document, not to the size of the window's own text.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            ctx.style_mut_of(theme, |st| {
                st.visuals.selection.bg_fill = ACCENT.gamma_multiply(if theme == egui::Theme::Dark { 0.55 } else { 0.45 });
                st.visuals.selection.stroke.color = st.visuals.strong_text_color();
                st.visuals.hyperlink_color = ACCENT;
            });
        }
        let found = dir.as_deref().map(recovery::orphans).unwrap_or_default();
        let fonts = Fonts::load();
        let speller = Speller::new(ctx.clone(), &s.language);
        let watch = Watch::new(ctx.clone());
        let app = Self {
            ctx,
            s,
            ed: Editor::new(new_doc()),
            font_names: fonts.names(),
            fonts,
            font_filter: String::new(),
            size_text: String::new(),
            cache: Cache::default(),
            layout: Layout::default(),
            laid: None,
            atlas: Atlas::default(),
            view: View::default(),
            find: FindState::default(),
            speller,
            spell_bar: SpellBar::default(),
            dialog: if found.is_empty() { Dialog::None } else { Dialog::Recover },
            clip: None,
            path: None,
            name: None,
            lost: Vec::new(),
            lost_ok: false,
            show_lost: false,
            saved: Some(0),
            after_save: None,
            watch,
            outside: false,
            unreadable: false,
            recovery: dir.as_deref().map(Recovery::new),
            found,
            allow_close: false,
            title: String::new(),
            words: (None, 0),
            hwnd: 0,
        };
        app.apply_theme();
        app
    }

    pub fn scale(&self) -> f32 {
        self.s.zoom / 100.0 * 96.0 / 72.0
    }

    pub fn relayout(&mut self) {
        if self.laid != Some(self.ed.revision) {
            self.layout = layout(&self.ed.doc, &mut self.fonts, &mut self.cache);
            self.laid = Some(self.ed.revision);
        }
    }

    fn apply_theme(&self) {
        self.ctx.set_theme(match self.s.theme {
            Theme::System => ThemePreference::System,
            Theme::Light => ThemePreference::Light,
            Theme::Dark => ThemePreference::Dark,
        });
    }

    pub fn error(&mut self, msg: impl Into<String>) {
        self.dialog = Dialog::Error(msg.into());
    }

    // -- files ---------------------------------------------------------------

    pub fn dirty(&self) -> bool {
        self.saved != Some(self.ed.revision)
    }

    pub fn display_name(&self) -> String {
        let from_path = self.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
        from_path.or_else(|| self.name.clone()).unwrap_or_else(|| "Untitled".to_owned())
    }

    fn stem(&self) -> String {
        let n = self.display_name();
        Path::new(&n).file_stem().map_or(n.clone(), |s| s.to_string_lossy().into_owned())
    }

    /// Do something that throws the document away, asking first if it isn't saved.
    pub fn request(&mut self, action: Pending) {
        if self.dirty() {
            self.dialog = Dialog::Confirm(action);
        } else {
            self.perform(action);
        }
    }

    pub fn perform(&mut self, action: Pending) {
        match action {
            Pending::New => self.set_doc(new_doc(), None, None, Vec::new()),
            Pending::OpenDialog => {
                let picked = rfd::FileDialog::new()
                    .add_filter("Documents", &["docx", "docm", "dotx", "dotm", "txt"])
                    .add_filter("All files", &["*"])
                    .pick_file();
                if let Some(p) = picked {
                    self.open_path(&p);
                }
            }
            Pending::OpenPath(p) => self.open_path(&p),
            Pending::Exit => {
                self.allow_close = true;
                self.ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn set_doc(&mut self, doc: Doc, path: Option<PathBuf>, name: Option<String>, lost: Vec<String>) {
        self.ed = Editor::new(doc);
        self.cache = Cache::default();
        self.laid = None;
        self.words.0 = None;
        self.view = View::default();
        self.spell_bar = SpellBar::default();
        self.show_lost = !lost.is_empty();
        (self.path, self.name, self.lost, self.lost_ok) = (path, name, lost, false);
        self.saved = Some(self.ed.revision);
        self.outside = false;
        self.watch.set(None);
        if let Some(r) = &mut self.recovery {
            r.clear();
        }
    }

    pub fn open_path(&mut self, path: &Path) {
        let version = Version::of(path);
        match file::open(path) {
            Ok(o) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
                let keep = (!o.copy).then(|| path.to_path_buf());
                self.set_doc(o.doc, keep, name, o.lost);
                self.watch.set(version.filter(|_| !o.copy));
                self.add_recent(path);
            }
            Err(e) => {
                self.s.recent.retain(|p| p != path);
                self.error(e);
            }
        }
    }

    /// Bring back work from a session that crashed. It counts as unsaved.
    pub fn recover(&mut self, f: &Found) {
        match file::open(&f.file) {
            Ok(o) => {
                self.set_doc(o.doc, f.info.path.clone(), None, f.info.lost.clone());
                self.watch.set(f.info.path.as_deref().and_then(Version::of));
                self.name = Some("Recovered document".into());
                self.saved = None;
                // Our own copy first, so there is never a moment without one.
                if let Some(r) = &mut self.recovery {
                    r.write(&self.ed.doc, self.ed.revision, &f.info);
                    r.finish();
                }
                recovery::discard(&f.file);
            }
            Err(e) => self.error(e),
        }
    }

    fn add_recent(&mut self, path: &Path) {
        let p = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        self.s.recent.retain(|r| *r != p);
        self.s.recent.insert(0, p);
        self.s.recent.truncate(MAX_RECENT);
    }

    /// Returns true once the document is on disk.
    pub fn save(&mut self) -> bool {
        let Some(path) = self.path.clone() else { return self.save_as() };
        self.outside |= self.watch.check();
        if self.outside {
            self.dialog = Dialog::Outside;
            return false;
        }
        if !self.lost.is_empty() && !self.lost_ok {
            self.dialog = Dialog::Lost;
            return false;
        }
        self.write_to(&path)
    }

    /// The user accepts that the original loses what FerroDoc can't keep.
    pub fn save_anyway(&mut self) {
        self.lost_ok = true;
        self.save();
    }

    /// The user prefers this version to the one another program saved.
    pub fn save_over(&mut self) {
        self.outside = false;
        self.save();
    }

    /// Show what another program saved, unless there is work here that would be lost.
    fn follow(&mut self) {
        if self.watch.changed() {
            (self.outside, self.unreadable) = (true, false);
        }
        let busy = self.dialog_open() || self.ctx.input(|i| i.pointer.any_down());
        if self.outside && !self.unreadable && !self.dirty() && !busy {
            self.load_outside(false);
        }
    }

    /// Take over the version on disk. Undo brings back what was here.
    pub fn load_outside(&mut self, asked: bool) {
        let Some(path) = self.path.clone() else { return };
        let version = Version::of(&path);
        match file::open(&path) {
            Ok(o) => {
                self.ed.replace_doc(o.doc);
                self.cache = Cache::default();
                self.laid = None;
                self.spell_bar.at = None;
                self.show_lost = !o.lost.is_empty() && o.lost != self.lost;
                (self.lost, self.lost_ok) = (o.lost, false);
                self.saved = Some(self.ed.revision);
                self.outside = false;
                self.watch.set(version);
            }
            Err(e) if asked => self.error(e),
            // Damaged or locked: the bar offers to try again.
            Err(_) => self.unreadable = true,
        }
    }

    pub fn save_as(&mut self) -> bool {
        // After a warning, don't suggest the very file it was about.
        let stem = self.stem();
        let name = if self.lost.is_empty() || self.lost_ok { stem } else { format!("{stem} (FerroDoc)") };
        let mut d = rfd::FileDialog::new().add_filter("Word document", &["docx"]).set_file_name(format!("{name}.docx"));
        if let Some(dir) = self.path.as_ref().and_then(|p| p.parent()) {
            d = d.set_directory(dir);
        }
        let Some(mut p) = d.save_file() else {
            self.after_save = None;
            return false;
        };
        if p.extension().is_none_or(|e| !e.eq_ignore_ascii_case("docx")) {
            let mut n = p.into_os_string();
            n.push(".docx");
            p = n.into();
        }
        if self.path.as_ref() != Some(&p) {
            self.lost_ok = true; // a copy: the original keeps everything
        } else if !self.lost.is_empty() && !self.lost_ok {
            self.dialog = Dialog::Lost;
            return false;
        }
        self.write_to(&p)
    }

    fn write_to(&mut self, path: &Path) -> bool {
        if let Err(e) = file::save(path, &self.ed.doc) {
            self.after_save = None;
            self.error(e);
            return false;
        }
        self.path = Some(path.to_path_buf());
        self.saved = Some(self.ed.revision);
        self.outside = false;
        self.watch.set(Version::of(path));
        self.show_lost = false;
        self.add_recent(path);
        if let Some(r) = &mut self.recovery {
            r.clear();
        }
        if let Some(a) = self.after_save.take() {
            self.perform(a);
        }
        true
    }

    pub fn save_then(&mut self, action: Pending) {
        self.after_save = Some(action);
        self.save();
    }

    pub fn cancel_save(&mut self) {
        self.after_save = None;
    }

    fn new_window() {
        if let Ok(exe) = std::env::current_exe() {
            _ = std::process::Command::new(exe).spawn();
        }
    }

    fn export_pdf(&mut self) {
        self.relayout();
        let stem = self.stem();
        let mut d = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_file_name(format!("{stem}.pdf"));
        if let Some(dir) = self.path.as_ref().and_then(|p| p.parent()) {
            d = d.set_directory(dir);
        }
        let Some(p) = d.save_file() else { return };
        let done = pdf::export(&self.ed.doc, &self.layout, &self.fonts, &stem)
            .and_then(|b| file::write_atomic(&p, &b).map_err(|e| format!("Could not save {}:\n{e}", p.display())));
        if let Err(e) = done {
            self.error(e);
        }
    }

    #[cfg(windows)]
    fn print(&mut self) {
        self.relayout();
        if let Err(e) = crate::print::print(self.hwnd, &self.ed.doc, &self.layout, &self.fonts, &self.display_name()) {
            self.error(e);
        }
    }

    #[cfg(not(windows))]
    fn print(&mut self) {
        _ = self.hwnd;
        self.error("Printing works on Windows only. Export a PDF instead.");
    }

    // -- editing -------------------------------------------------------------

    pub fn copy(&mut self) {
        if !self.ed.sel.is_empty() {
            let f = self.ed.copy();
            // A lone picture has no text; the mark keeps the clipboard from looking empty.
            self.ctx.copy_text(clip_text(&f));
            self.clip = Some(f);
        }
    }

    pub fn cut(&mut self) {
        if !self.ed.sel.is_empty() {
            self.copy();
            self.ed.backspace(false);
            self.touched();
        }
    }

    /// Paste from a menu, where no paste event comes along.
    pub fn paste(&mut self) {
        let Ok(mut c) = arboard::Clipboard::new() else { return };
        if let Ok(t) = c.get_text() {
            self.paste_text(&t);
        } else if let Ok(i) = c.get_image() {
            match ImageData::from_rgba(i.width as u32, i.height as u32, i.bytes.into_owned()) {
                Ok(img) => self.insert_picture(img),
                Err(e) => self.error(e),
            }
        }
    }

    pub fn paste_text(&mut self, t: &str) {
        let same = |f: &&Fragment| clip_text(f).replace('\r', "") == t.replace('\r', "");
        match self.clip.as_ref().filter(same) {
            // Our own copy is still on the clipboard: keep its formatting.
            Some(f) => self.ed.paste(f),
            None => self.ed.type_text(t),
        }
        self.touched();
    }

    pub fn insert_picture(&mut self, img: ImageData) {
        let p = &self.ed.doc.page;
        self.ed.insert_image(img, (p.text_width(), p.text_height() * 0.8));
        self.touched();
    }

    fn picture_dialog(&mut self) {
        let picked = rfd::FileDialog::new()
            .add_filter("Pictures", &["png", "jpg", "jpeg", "gif", "bmp", "tif", "tiff", "webp"])
            .pick_file();
        if let Some(p) = picked {
            self.insert_picture_file(&p);
        }
    }

    fn insert_picture_file(&mut self, p: &Path) {
        let img = std::fs::read(p).map_err(|e| format!("Could not open {}:\n{e}", p.display())).and_then(ImageData::from_bytes);
        match img {
            Ok(i) => self.insert_picture(i),
            Err(e) => self.error(e),
        }
    }

    pub fn open_link(&mut self, url: &str) {
        // Only web and mail addresses: a document must not be able to start programs.
        let lower = url.to_lowercase();
        let ok = ["http://", "https://", "mailto:"].iter().any(|s| lower.starts_with(s));
        if !ok {
            return self.error(format!("FerroDoc only opens web and mail links. This one points to:\n{url}"));
        }
        if let Err(e) = webbrowser::open(url) {
            self.error(format!("The link could not be opened: {e}"));
        }
    }

    pub fn toggle_bold(&mut self) {
        let on = self.ed.all_chars(|s| s.bold);
        self.ed.format(|s| s.bold = !on);
    }

    pub fn toggle_italic(&mut self) {
        let on = self.ed.all_chars(|s| s.italic);
        self.ed.format(|s| s.italic = !on);
    }

    pub fn toggle_underline(&mut self) {
        let on = self.ed.all_chars(|s| s.underline);
        self.ed.format(|s| s.underline = !on);
    }

    fn set_named_style(&mut self, name: &str) {
        if let Some(id) = self.ed.doc.style_id(name) {
            self.ed.set_style(&id);
        }
    }

    fn insert_date(&mut self) {
        self.ed.type_text(&today());
        self.touched();
    }

    fn edit_part(&mut self, part: Part) {
        self.ed.set_part(part);
        self.touched();
    }

    fn zoom_to_width(&mut self) {
        let fit = (self.view.width - 60.0) / (self.ed.doc.page.w * 96.0 / 72.0) * 100.0;
        self.s.zoom = fit.clamp(25.0, 500.0).floor();
    }

    // -- input ---------------------------------------------------------------

    fn shortcuts(&mut self) {
        let ctx = self.ctx.clone();
        // egui ignores an extra Alt, but AltGr counts as Ctrl+Alt: AltGr+S types a letter, it doesn't save.
        let hit = |m: Modifiers, k: Key| {
            ctx.input_mut(|i| i.modifiers.alt == m.alt && i.consume_shortcut(&KeyboardShortcut::new(m, k)))
        };
        let ctrl = Modifiers::COMMAND;
        let shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let alt = Modifiers::COMMAND | Modifiers::ALT;

        // Longer combinations first, so Ctrl+S doesn't swallow Ctrl+Shift+S.
        if hit(shift, Key::N) {
            Self::new_window();
        }
        if hit(shift, Key::S) || hit(Modifiers::NONE, Key::F12) {
            self.save_as();
        }
        if hit(ctrl, Key::N) {
            self.request(Pending::New);
        }
        if hit(ctrl, Key::O) {
            self.request(Pending::OpenDialog);
        }
        if hit(ctrl, Key::S) {
            self.save();
        }
        if hit(ctrl, Key::P) {
            self.print();
        }
        if hit(ctrl, Key::F) {
            self.open_find(false);
        }
        if hit(ctrl, Key::H) {
            self.open_find(true);
        }
        if hit(Modifiers::NONE, Key::F7) {
            self.next_mistake();
        }
        if hit(Modifiers::SHIFT, Key::F3) {
            self.find_step(false);
        }
        if hit(Modifiers::NONE, Key::F3) {
            self.find_step(true);
        }

        // The rest changes the text, so leave it alone while a search box has the keyboard.
        if !ctx.memory(|m| m.has_focus(editor_id())) {
            return;
        }
        let mut done = true;
        if hit(shift, Key::Z) || hit(ctrl, Key::Y) {
            self.ed.redo();
        } else if hit(ctrl, Key::Z) {
            self.ed.undo();
        } else if hit(ctrl, Key::A) {
            self.ed.select_all();
            self.view.focus = true;
            return;
        } else if hit(ctrl, Key::B) {
            self.toggle_bold();
        } else if hit(ctrl, Key::I) {
            self.toggle_italic();
        } else if hit(ctrl, Key::U) {
            self.toggle_underline();
        } else if hit(shift, Key::L) {
            self.ed.toggle_list(true);
        } else if hit(ctrl, Key::L) {
            self.ed.format_paras(|p| p.align = Align::Left);
        } else if hit(ctrl, Key::E) {
            self.ed.format_paras(|p| p.align = Align::Center);
        } else if hit(ctrl, Key::R) {
            self.ed.format_paras(|p| p.align = Align::Right);
        } else if hit(ctrl, Key::J) {
            self.ed.format_paras(|p| p.align = Align::Justify);
        } else if hit(ctrl, Key::K) {
            self.link_dialog();
        } else if hit(ctrl, Key::Space) {
            self.ed.clear_formatting();
        } else if hit(shift, Key::M) {
            self.ed.indent(-1);
        } else if hit(ctrl, Key::M) {
            self.ed.indent(1);
        } else if hit(ctrl, Key::Num1) {
            self.ed.format_paras(|p| p.line = LineSpacing::Multiple(1.0));
        } else if hit(ctrl, Key::Num5) {
            self.ed.format_paras(|p| p.line = LineSpacing::Multiple(1.5));
        } else if hit(ctrl, Key::Num2) {
            self.ed.format_paras(|p| p.line = LineSpacing::Multiple(2.0));
        } else if hit(shift, Key::Plus) || hit(shift, Key::Equals) || hit(ctrl, Key::Plus) {
            let on = self.ed.all_chars(|s| s.vert == Vert::Super);
            self.ed.format(|s| s.vert = if on { Vert::Normal } else { Vert::Super });
        } else if hit(ctrl, Key::Equals) {
            let on = self.ed.all_chars(|s| s.vert == Vert::Sub);
            self.ed.format(|s| s.vert = if on { Vert::Normal } else { Vert::Sub });
        } else if hit(alt, Key::Num1) {
            self.set_named_style("Heading 1");
        } else if hit(alt, Key::Num2) {
            self.set_named_style("Heading 2");
        } else if hit(alt, Key::Num3) {
            self.set_named_style("Heading 3");
        } else if hit(alt, Key::Num0) {
            self.set_named_style("Normal");
        } else if hit(Modifiers::ALT | Modifiers::SHIFT, Key::D) {
            self.insert_date();
        } else if let Some(up) = self.size_keys() {
            self.step_size(up);
        } else {
            done = false;
        }
        if done {
            self.touched();
        }
    }

    /// Ctrl+Shift+> and <. Which key that is depends on the keyboard layout, so go by position.
    fn size_keys(&self) -> Option<bool> {
        self.ctx.input_mut(|i| {
            let at = i.events.iter().position(|e| {
                matches!(e, egui::Event::Key { pressed: true, modifiers, physical_key: Some(Key::Period | Key::Comma), .. }
                    if modifiers.command && modifiers.shift)
            })?;
            let e = i.events.remove(at);
            Some(matches!(e, egui::Event::Key { physical_key: Some(Key::Period), .. }))
        })
    }

    fn dropped_files(&mut self) {
        let Some(p) = self.ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf())) else { return };
        let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if ["png", "jpg", "jpeg", "gif", "bmp", "tif", "tiff", "webp"].contains(&ext.as_str()) {
            self.insert_picture_file(&p);
        } else {
            self.request(Pending::OpenPath(p));
        }
    }

    // -- chrome --------------------------------------------------------------

    fn menus(&mut self, ui: &mut egui::Ui) {
        let item = |label: &str, keys: &str| Button::new(label.to_owned()).shortcut_text(keys.to_owned());

        ui.menu_button("File", |ui| {
            if ui.add(item("New", "Ctrl+N")).clicked() {
                self.request(Pending::New);
            }
            if ui.add(item("New Window", "Ctrl+Shift+N")).clicked() {
                Self::new_window();
            }
            if ui.add(item("Open…", "Ctrl+O")).clicked() {
                self.request(Pending::OpenDialog);
            }
            ui.add_enabled_ui(!self.s.recent.is_empty(), |ui| {
                ui.menu_button("Open Recent", |ui| {
                    for p in self.s.recent.clone() {
                        if ui.button(p.display().to_string()).clicked() {
                            self.request(Pending::OpenPath(p));
                        }
                    }
                    ui.separator();
                    if ui.button("Clear list").clicked() {
                        self.s.recent.clear();
                    }
                });
            });
            if ui.add(item("Save", "Ctrl+S")).clicked() {
                self.save();
            }
            if ui.add(item("Save As…", "Ctrl+Shift+S")).clicked() {
                self.save_as();
            }
            if ui.button("Export as PDF…").clicked() {
                self.export_pdf();
            }
            ui.separator();
            if ui.button("Page Setup…").clicked() {
                self.dialog = Dialog::Page(self.ed.doc.page);
            }
            if ui.add(item("Print…", "Ctrl+P")).clicked() {
                self.print();
            }
            ui.separator();
            if ui.add(item("Exit", "Alt+F4")).clicked() {
                self.request(Pending::Exit);
            }
        });

        ui.menu_button("Edit", |ui| {
            let some = !self.ed.sel.is_empty();
            let mut done = true;
            if ui.add_enabled(self.ed.can_undo(), item("Undo", "Ctrl+Z")).clicked() {
                self.ed.undo();
            } else if ui.add_enabled(self.ed.can_redo(), item("Redo", "Ctrl+Y")).clicked() {
                self.ed.redo();
            } else {
                done = false;
            }
            ui.separator();
            if ui.add_enabled(some, item("Cut", "Ctrl+X")).clicked() {
                self.cut();
            }
            if ui.add_enabled(some, item("Copy", "Ctrl+C")).clicked() {
                self.copy();
            }
            if ui.add(item("Paste", "Ctrl+V")).clicked() {
                self.paste();
            }
            if ui.add_enabled(some, item("Delete", "Del")).clicked() {
                self.ed.backspace(false);
                done = true;
            }
            if ui.add(item("Select All", "Ctrl+A")).clicked() {
                self.ed.select_all();
            }
            ui.separator();
            if ui.add(item("Find…", "Ctrl+F")).clicked() {
                self.open_find(false);
            }
            if ui.add(item("Replace…", "Ctrl+H")).clicked() {
                self.open_find(true);
            }
            if done {
                self.touched();
            }
        });

        ui.menu_button("Insert", |ui| {
            if ui.button("Picture…").clicked() {
                self.picture_dialog();
            }
            ui.add_enabled_ui(!self.ed.touches_table(), |ui| {
                ui.menu_button("Table", |ui| self.table_grid(ui));
                if ui.add_enabled(self.ed.part == Part::Body, item("Page Break", "Ctrl+Enter")).clicked() {
                    self.ed.page_break();
                    self.touched();
                }
            });
            if ui.add(item("Link…", "Ctrl+K")).clicked() {
                self.link_dialog();
            }
            if ui.add(item("Date", "Alt+Shift+D")).clicked() {
                self.insert_date();
            }
            if ui.button("Line Across the Page").clicked() {
                self.ed.format_paras(|p| p.bottom_line = if p.bottom_line.is_some() { None } else { Some([0; 3]) });
                self.touched();
            }
            ui.separator();
            if ui.button("Edit Header").clicked() {
                self.edit_part(Part::Header);
            }
            if ui.button("Edit Footer").clicked() {
                self.edit_part(Part::Footer);
            }
            ui.menu_button("Page Numbers", |ui| {
                if ui.button("In the header").clicked() {
                    self.ed.add_page_numbers(Part::Header);
                }
                if ui.button("In the footer").clicked() {
                    self.ed.add_page_numbers(Part::Footer);
                }
                ui.add_enabled_ui(self.ed.part != Part::Body, |ui| {
                    if ui.button("Page number here").clicked() {
                        self.ed.insert_field(Obj::PageNumber);
                    }
                    if ui.button("Number of pages here").clicked() {
                        self.ed.insert_field(Obj::PageCount);
                    }
                });
            });
        });

        ui.menu_button("Format", |ui| {
            let mut done = true;
            if ui.add(item("Bold", "Ctrl+B")).clicked() {
                self.toggle_bold();
            } else if ui.add(item("Italic", "Ctrl+I")).clicked() {
                self.toggle_italic();
            } else if ui.add(item("Underline", "Ctrl+U")).clicked() {
                self.toggle_underline();
            } else if ui.add(item("Clear Formatting", "Ctrl+Space")).clicked() {
                self.ed.clear_formatting();
            } else {
                done = false;
            }
            ui.separator();
            if ui.button("Paragraph…").clicked() {
                self.paragraph_dialog();
            }
            if ui.button("Bulleted List").clicked() {
                self.ed.toggle_list(true);
                done = true;
            }
            if ui.button("Numbered List").clicked() {
                self.ed.toggle_list(false);
                done = true;
            }
            ui.add_enabled_ui(self.ed.list_kind() == Some(false), |ui| {
                if ui.button("Restart Numbering").clicked() {
                    self.ed.restart_list();
                }
            });
            ui.separator();
            ui.checkbox(&mut self.s.auto_lists, "Start lists by typing \"- \" or \"1. \"");
            if done {
                self.touched();
            }
        });

        ui.menu_button("Table", |ui| {
            ui.add_enabled_ui(!self.ed.touches_table(), |ui| ui.menu_button("Insert Table", |ui| self.table_grid(ui)));
            ui.separator();
            self.table_menu(ui);
        });

        ui.menu_button("Spelling", |ui| {
            if ui.add(item("Check Spelling", "F7")).clicked() {
                self.next_mistake();
            }
            ui.checkbox(&mut self.s.spelling, "Underline mistakes");
            ui.separator();
            if self.speller.languages.is_empty() {
                ui.label("Windows has no spelling dictionary installed");
            }
            for (tag, name) in self.speller.languages.clone() {
                if ui.radio(self.speller.language == tag, name).clicked() {
                    self.speller.set_language(&tag);
                    self.s.language = tag;
                }
            }
            ui.separator();
            if ui.button("Add Languages in Windows…").clicked() {
                _ = webbrowser::open("ms-settings:regionlanguage");
            }
        });

        ui.menu_button("View", |ui| {
            for z in [50.0, 75.0, 100.0, 125.0, 150.0, 200.0] {
                if ui.radio(self.s.zoom == z, format!("{z:.0}%")).clicked() {
                    self.s.zoom = z;
                }
            }
            if ui.button("Fit Page Width").clicked() {
                self.zoom_to_width();
            }
            ui.separator();
            for (t, name) in [(Theme::System, "System theme"), (Theme::Light, "Light"), (Theme::Dark, "Dark")] {
                if ui.radio(self.s.theme == t, name).clicked() {
                    self.s.theme = t;
                    self.apply_theme();
                }
            }
        });

        ui.menu_button("Help", |ui| {
            if ui.button("Keyboard Shortcuts").clicked() {
                self.dialog = Dialog::Shortcuts;
            }
            if ui.button(format!("About {APP_NAME}")).clicked() {
                self.dialog = Dialog::About;
            }
        });
    }

    /// Pick a table size by pointing.
    fn table_grid(&mut self, ui: &mut egui::Ui) {
        const COLS: usize = 8;
        const ROWS: usize = 10;
        let cell = 20.0;
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(COLS as f32, ROWS as f32) * cell, egui::Sense::click());
        let at = resp.hover_pos().map(|p| {
            let v = (p - rect.min) / cell;
            ((v.x as usize).min(COLS - 1) + 1, (v.y as usize).min(ROWS - 1) + 1)
        });
        for r in 0..ROWS {
            for c in 0..COLS {
                let b = egui::Rect::from_min_size(rect.min + egui::vec2(c as f32, r as f32) * cell, egui::Vec2::splat(cell)).shrink(1.5);
                let on = at.is_some_and(|(w, h)| c < w && r < h);
                let color = if on { ACCENT } else { ui.visuals().weak_text_color() };
                if on {
                    ui.painter().rect_filled(b, 1.0, ACCENT.gamma_multiply(0.35));
                }
                ui.painter().rect_stroke(b, 1.0, egui::Stroke::new(1.0, color), egui::StrokeKind::Inside);
            }
        }
        ui.label(at.map_or("Point at a size".to_owned(), |(c, r)| format!("{c} columns, {r} rows")));
        if let (true, Some((c, r))) = (resp.clicked(), at) {
            self.ed.insert_table(r, c, self.ed.doc.page.text_width());
            self.touched();
            ui.close();
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        if self.words.0 != Some(self.ed.revision) {
            self.words = (Some(self.ed.revision), self.ed.doc.word_count());
        }
        ui.horizontal(|ui| {
            ui.label(format!("Page {} of {}", (self.view.page + 1).min(self.layout.pages.len().max(1)), self.layout.pages.len()));
            ui.separator();
            if self.ed.sel.is_empty() {
                ui.label(format!("{} word{}", self.words.1, if self.words.1 == 1 { "" } else { "s" }));
            } else {
                ui.label(format!("{} of {} words", count_words(self.ed.selected_text().chars()), self.words.1));
            }
            if self.ed.part != Part::Body {
                ui.separator();
                if ui.button("Close header and footer (Esc)").clicked() {
                    self.edit_part(Part::Body);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = ui.label(format!("{:.0}%", self.s.zoom));
                let slider = Slider::new(&mut self.s.zoom, 25.0..=300.0).show_value(false).step_by(5.0);
                ui.add(slider).labelled_by(label.id).on_hover_text("Zoom");
            });
        });
    }

    fn lost_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("FerroDoc can't keep everything in this file: {}.", self.lost.join("; ")));
            ui.label("The original stays as it is until you save over it.");
            if ui.button("OK").clicked() {
                self.show_lost = false;
            }
        });
    }

    fn outside_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Another program changed {}.", self.display_name()));
            if ui.button("Load That Version").on_hover_text("Undo brings yours back").clicked() {
                self.load_outside(true);
            }
            if ui.button("Keep Mine").on_hover_text("Saving replaces the other version").clicked() {
                self.outside = false;
            }
        });
    }

    fn update_title(&mut self) {
        let title = format!("{}{} - {APP_NAME}", if self.dirty() { "*" } else { "" }, self.display_name());
        if title != self.title {
            self.ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.ctx.input(|i| i.viewport().close_requested()) && !self.allow_close && self.dirty() {
            self.ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.dialog = Dialog::Confirm(Pending::Exit);
        }
        self.follow();
        if !self.dialog_open() {
            self.dropped_files();
            self.shortcuts();
            let z = self.ctx.input(|i| i.zoom_delta());
            if z != 1.0 {
                self.s.zoom = (self.s.zoom * z).clamp(25.0, 500.0);
            }
        }

        Panel::top("menu-bar").show(ui, |ui| {
            MenuBar::new().ui(ui, |ui| self.menus(ui));
        });
        Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(3.0);
            self.toolbar(ui);
            ui.add_space(3.0);
        });
        if self.show_lost {
            let fill = ACCENT.gamma_multiply(0.22);
            Panel::top("lost").frame(Frame::new().fill(fill).inner_margin(8.0)).show(ui, |ui| self.lost_bar(ui));
        }
        if self.outside && (self.dirty() || self.unreadable) {
            let fill = ACCENT.gamma_multiply(0.22);
            Panel::top("outside").frame(Frame::new().fill(fill).inner_margin(8.0)).show(ui, |ui| self.outside_bar(ui));
        }
        if self.find.open {
            Panel::top("find").show(ui, |ui| self.find_bar(ui));
        }
        if self.spell_bar.open {
            Panel::top("spelling").show(ui, |ui| self.spelling_bar(ui));
        }
        Panel::bottom("status-bar").show(ui, |ui| self.status_bar(ui));
        CentralPanel::no_frame().show(ui, |ui| self.pages(ui));

        self.dialogs();
        self.update_title();

        let info = Info { path: self.path.clone(), lost: if self.lost_ok { Vec::new() } else { self.lost.clone() } };
        let (rev, dirty) = (self.ed.revision, self.dirty());
        if let Some(wait) = self.recovery.as_mut().and_then(|r| r.tick(&self.ed.doc, rev, dirty, &info)) {
            self.ctx.request_repaint_after(wait);
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.s);
    }
}

fn clip_text(f: &Fragment) -> String {
    if f.text.is_empty() { " ".to_owned() } else { f.text.clone() }
}

pub fn new_doc() -> Doc {
    let mut d = Doc::default();
    if letter_paper() {
        (d.page.w, d.page.h) = LETTER;
    }
    d
}

/// Whether this PC's region uses Letter paper instead of A4.
#[cfg(windows)]
pub fn letter_paper() -> bool {
    use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_IPAPERSIZE};
    let mut buf = [0u16; 4];
    // SAFETY: the buffer is passed with its length; a null name means the user's own region.
    let n = unsafe { GetLocaleInfoEx(windows::core::PCWSTR::null(), LOCALE_IPAPERSIZE, Some(&mut buf)) };
    n > 0 && buf[0] == u16::from(b'1') && buf[1] == 0
}

#[cfg(not(windows))]
pub fn letter_paper() -> bool {
    false
}

/// Today's date the way this PC writes it out in full.
#[cfg(windows)]
fn today() -> String {
    use windows::Win32::Globalization::{DATE_LONGDATE, GetDateFormatEx};
    use windows::core::PCWSTR;
    let mut buf = [0u16; 128];
    // SAFETY: as above; no date given means today.
    let n = unsafe { GetDateFormatEx(PCWSTR::null(), DATE_LONGDATE, None, PCWSTR::null(), Some(&mut buf), PCWSTR::null()) };
    String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
}

#[cfg(not(windows))]
fn today() -> String {
    String::new()
}

fn hwnd(cc: &eframe::CreationContext<'_>) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}
