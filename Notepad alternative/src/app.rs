//! The Ferronote window: menus, editor, dialogs and status bar.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align2, Button, CentralPanel, Event, FontFamily, FontId, Frame, Id, Key, KeyboardShortcut,
    Margin, MenuBar, Modal, Modifiers, Panel, Rect, ScrollArea, TextEdit, ThemePreference, ViewportCommand, pos2, vec2,
    text::{CCursor, CCursorRange},
    text_edit::TextEditState,
};
use serde::{Deserialize, Serialize};

use crate::document::{Document, Encoding, LineEnding};
use crate::editing::{self, EditConfig, Sel};
use crate::fonts;

const APP_NAME: &str = "Ferronote";
const MAX_RECENT: usize = 10;

// ---------------------------------------------------------------------------
// Settings (saved between runs)

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    System,
    Light,
    Dark,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub word_wrap: bool,
    pub font_name: String,
    pub font_size: f32,
    pub zoom: f32,
    pub show_status_bar: bool,
    pub show_line_numbers: bool,
    pub auto_pair: bool,
    pub auto_indent: bool,
    pub use_spaces: bool,
    pub tab_width: usize,
    pub theme: Theme,
    pub recent: Vec<PathBuf>,
    pub match_case: bool,
    pub wrap_around: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            word_wrap: true,
            font_name: fonts::default_name(),
            font_size: 15.0,
            zoom: 100.0,
            show_status_bar: true,
            show_line_numbers: false,
            auto_pair: true,
            auto_indent: true,
            use_spaces: true,
            tab_width: 4,
            theme: Theme::System,
            recent: Vec::new(),
            match_case: false,
            wrap_around: true,
        }
    }
}

// ---------------------------------------------------------------------------

/// Actions that throw away the current document, so they ask to save first.
#[derive(Clone)]
enum Pending {
    New,
    OpenDialog,
    OpenPath(PathBuf),
    Exit,
}

#[derive(Default)]
struct FindState {
    open: bool,
    replace: bool,
    needle: String,
    replacement: String,
    message: String,
    focus_field: bool,
}

pub struct NoteApp {
    ctx: egui::Context,
    s: Settings,
    doc: Document,
    editor_id: Id,

    pending_sel: Option<Sel>,
    /// egui collapses the selection of an unfocused TextEdit, so a selection made
    /// while another window has focus (e.g. a Find result) is kept here.
    held_sel: Option<Sel>,
    scroll_to_cursor: bool,
    focus_editor: bool,

    find: FindState,
    goto: Option<String>,
    confirm: Option<Pending>,
    error: Option<String>,
    font_window: bool,
    about: bool,
    allow_close: bool,
    last_title: String,
    available_fonts: Vec<String>,
}

impl NoteApp {
    pub fn new(cc: &eframe::CreationContext<'_>, open_path: Option<PathBuf>) -> Self {
        let s: Settings = cc.storage.and_then(|st| eframe::get_value(st, eframe::APP_KEY)).unwrap_or_default();
        let ctx = cc.egui_ctx.clone();
        // Ctrl +/- zooms the text, not the whole window.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);

        let mut app = Self {
            ctx,
            s,
            doc: Document::default(),
            editor_id: Id::unique("ferronote-editor"),
            pending_sel: None,
            held_sel: None,
            scroll_to_cursor: false,
            focus_editor: true,
            find: FindState::default(),
            goto: None,
            confirm: None,
            error: None,
            font_window: false,
            about: false,
            allow_close: false,
            last_title: String::new(),
            available_fonts: fonts::available(),
        };
        app.apply_theme();
        app.apply_font();
        if let Some(p) = open_path {
            app.open_path(&p);
        }
        app
    }

    // -- helpers ------------------------------------------------------------

    fn edit_config(&self) -> EditConfig {
        EditConfig {
            auto_pair: self.s.auto_pair,
            auto_indent: self.s.auto_indent,
            use_spaces: self.s.use_spaces,
            tab_width: self.s.tab_width,
        }
    }

    fn font_px(&self) -> f32 {
        (self.s.font_size * self.s.zoom / 100.0).clamp(4.0, 400.0)
    }

    fn apply_theme(&self) {
        self.ctx.set_theme(match self.s.theme {
            Theme::System => ThemePreference::System,
            Theme::Light => ThemePreference::Light,
            Theme::Dark => ThemePreference::Dark,
        });
    }

    fn apply_font(&mut self) {
        if let Err(e) = fonts::apply(&self.ctx, &self.s.font_name) {
            self.error = Some(e);
            self.s.font_name = fonts::BUILTIN_MONO.to_owned();
        }
    }

    fn editor_focused(&self) -> bool {
        self.ctx.memory(|m| m.has_focus(self.editor_id))
    }

    /// The editor's current selection, read from egui's stored TextEdit state.
    fn sel(&self) -> Sel {
        if let Some(s) = self.pending_sel {
            return s;
        }
        if let Some(s) = self.held_sel
            && !self.editor_focused()
        {
            return s;
        }
        let n = editing::char_len(&self.doc.text);
        TextEditState::load(&self.ctx, self.editor_id)
            .and_then(|st| st.cursor.char_range())
            .map_or(Sel::caret(0), |r| Sel::new(r.secondary.index.0.min(n), r.primary.index.0.min(n)))
    }

    fn store_sel(&self, sel: Sel) {
        let mut st = TextEditState::load(&self.ctx, self.editor_id).unwrap_or_default();
        let range = CCursorRange { primary: CCursor::new(sel.cursor), secondary: CCursor::new(sel.anchor), h_pos: None };
        st.cursor.set_char_range(Some(range));
        st.store(&self.ctx, self.editor_id);
    }

    /// Run an editing operation on the text and the current selection.
    fn edit(&mut self, f: impl FnOnce(&mut String, Sel) -> Sel) {
        let sel = self.sel();
        let before = self.doc.text.len();
        let new_sel = f(&mut self.doc.text, sel);
        if self.doc.text.len() != before || new_sel != sel {
            self.doc.modified = true;
        }
        self.pending_sel = Some(new_sel);
        self.scroll_to_cursor = true;
        self.focus_editor = true;
    }

    fn select(&mut self, sel: Sel) {
        self.pending_sel = Some(sel);
        self.scroll_to_cursor = true;
    }

    fn selected_text(&self) -> String {
        let s = self.sel();
        editing::slice(&self.doc.text, s.start(), s.end()).to_owned()
    }

    fn reset_editor_state(&mut self) {
        // Drops the undo history and cursor of the previous document.
        TextEditState::default().store(&self.ctx, self.editor_id);
        self.held_sel = None;
        self.pending_sel = Some(Sel::caret(0));
        self.focus_editor = true;
    }

    fn show_error(&mut self, msg: impl Into<String>) {
        self.error = Some(msg.into());
    }

    // -- file commands ------------------------------------------------------

    fn request(&mut self, action: Pending) {
        if self.doc.modified {
            self.confirm = Some(action);
        } else {
            self.perform(action);
        }
    }

    fn perform(&mut self, action: Pending) {
        match action {
            Pending::New => {
                self.doc = Document::default();
                self.reset_editor_state();
            }
            Pending::OpenDialog => {
                let mut dlg = rfd::FileDialog::new()
                    .add_filter("Text Documents (*.txt)", &["txt"])
                    .add_filter("All Files (*.*)", &["*"]);
                if let Some(dir) = self.doc.path.as_ref().and_then(|p| p.parent()) {
                    dlg = dlg.set_directory(dir);
                }
                if let Some(p) = dlg.pick_file() {
                    self.open_path(&p);
                }
            }
            Pending::OpenPath(p) => self.open_path(&p),
            Pending::Exit => {
                self.allow_close = true;
                self.ctx.send_viewport_cmd(ViewportCommand::Close);
                self.ctx.request_repaint();
            }
        }
    }

    fn open_path(&mut self, path: &Path) {
        match Document::open(path) {
            Ok(doc) => {
                self.doc = doc;
                self.reset_editor_state();
                self.add_recent(path);
            }
            Err(e) => {
                self.s.recent.retain(|r| r != path);
                self.show_error(format!("Could not open \"{}\":\n{e}", path.display()));
            }
        }
    }

    fn add_recent(&mut self, path: &Path) {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
        self.s.recent.retain(|r| *r != path);
        self.s.recent.insert(0, path);
        self.s.recent.truncate(MAX_RECENT);
    }

    /// Save to the current file (asks for a name if there is none). Returns `true` on success.
    fn save(&mut self) -> bool {
        match self.doc.path.clone() {
            Some(p) => self.write_to(&p),
            None => self.save_as(),
        }
    }

    fn save_as(&mut self) -> bool {
        let mut dlg = rfd::FileDialog::new()
            .add_filter("Text Documents (*.txt)", &["txt"])
            .add_filter("All Files (*.*)", &["*"])
            .set_file_name(if self.doc.path.is_some() { self.doc.display_name() } else { "Untitled.txt".to_owned() });
        if let Some(dir) = self.doc.path.as_ref().and_then(|p| p.parent()) {
            dlg = dlg.set_directory(dir);
        }
        match dlg.save_file() {
            Some(p) => self.write_to(&p),
            None => false,
        }
    }

    fn write_to(&mut self, path: &Path) -> bool {
        match self.doc.save_to(path) {
            Ok(lossy) => {
                self.doc.path = Some(path.to_owned());
                self.doc.modified = false;
                self.add_recent(path);
                if lossy {
                    self.show_error(
                        "Some characters can't be stored as ANSI and were replaced.\n\
                         Choose UTF-8 in the status bar to keep them.",
                    );
                }
                true
            }
            Err(e) => {
                self.show_error(format!("Could not save \"{}\":\n{e}", path.display()));
                false
            }
        }
    }

    fn new_window() {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).spawn();
        }
    }

    // -- edit commands ------------------------------------------------------

    fn undo_redo(&mut self, redo: bool) {
        let mut st = TextEditState::load(&self.ctx, self.editor_id).unwrap_or_default();
        let range = st.cursor.char_range().unwrap_or_else(|| CCursorRange::one(CCursor::new(0)));
        let mut undoer = st.undoer();
        let current = (range, self.doc.text.clone());
        let restored = if redo { undoer.redo(&current).cloned() } else { undoer.undo(&current).cloned() };
        if let Some((r, text)) = restored {
            self.held_sel = None;
            self.doc.text = text;
            self.doc.modified = true;
            st.cursor.set_char_range(Some(r));
            st.set_undoer(undoer);
            st.store(&self.ctx, self.editor_id);
            self.scroll_to_cursor = true;
        }
        self.focus_editor = true;
    }

    fn copy(&self) {
        let t = self.selected_text();
        if !t.is_empty() {
            self.ctx.copy_text(t.replace('\n', "\r\n"));
        }
    }

    fn cut(&mut self) {
        self.copy();
        self.edit(|t, s| editing::insert_plain(t, s, ""));
    }

    fn paste(&mut self) {
        match arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
            Ok(t) => {
                let t = editing::normalize_newlines(&t);
                self.edit(|text, s| editing::insert_plain(text, s, &t));
            }
            Err(_) => self.focus_editor = true,
        }
    }

    fn insert_time_date(&mut self) {
        let stamp = chrono::Local::now().format("%-I:%M %p %-m/%-d/%Y").to_string();
        self.edit(|t, s| editing::insert_plain(t, s, &stamp));
    }

    fn zoom_by(&mut self, delta: f32) {
        self.s.zoom = (self.s.zoom + delta).clamp(10.0, 500.0).round();
    }

    // -- find & replace -----------------------------------------------------

    fn open_find(&mut self, replace: bool) {
        let sel = self.selected_text();
        if !sel.is_empty() && !sel.contains('\n') {
            self.find.needle = sel;
        }
        self.find.open = true;
        self.find.replace = replace;
        self.find.focus_field = true;
        self.find.message.clear();
    }

    /// Returns true if a match was found and selected.
    fn find_next(&mut self, forward: bool) -> bool {
        if self.find.needle.is_empty() {
            self.open_find(self.find.replace);
            return false;
        }
        let sel = self.sel();
        let from = if forward { sel.end() } else { sel.start() };
        match editing::find(&self.doc.text, &self.find.needle, from, forward, self.s.match_case, self.s.wrap_around) {
            Some((a, b)) => {
                self.select(Sel::new(a, b));
                self.find.message.clear();
                true
            }
            None => {
                self.find.message = format!("Cannot find \"{}\"", self.find.needle);
                false
            }
        }
    }

    fn replace_one(&mut self) {
        let sel = self.sel();
        if !sel.is_empty() && editing::selection_matches(&self.doc.text, sel, &self.find.needle, self.s.match_case) {
            let repl = self.find.replacement.clone();
            let new = editing::insert_plain(&mut self.doc.text, sel, &repl);
            self.doc.modified = true;
            self.select(new);
        }
        self.find_next(true);
    }

    fn replace_all(&mut self) {
        if self.find.needle.is_empty() {
            return;
        }
        let n = editing::replace_all(&mut self.doc.text, &self.find.needle, &self.find.replacement, self.s.match_case);
        if n > 0 {
            self.doc.modified = true;
            self.select(Sel::caret(0));
        }
        self.find.message = format!("Replaced {n} occurrence{}", if n == 1 { "" } else { "s" });
    }

    // -- input --------------------------------------------------------------

    fn handle_shortcuts(&mut self) {
        let sc = |m: Modifiers, k: Key| KeyboardShortcut::new(m, k);
        let ctrl = Modifiers::COMMAND;
        let ctrl_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let ctx = self.ctx.clone();
        let consume = |s: KeyboardShortcut| ctx.input_mut(|i| i.consume_shortcut(&s));

        // Longer combinations first, so Ctrl+S doesn't swallow Ctrl+Shift+S.
        if consume(sc(ctrl_shift, Key::N)) {
            Self::new_window();
        }
        if consume(sc(ctrl_shift, Key::S)) {
            self.save_as();
        }
        if consume(sc(ctrl, Key::N)) {
            self.request(Pending::New);
        }
        if consume(sc(ctrl, Key::O)) {
            self.request(Pending::OpenDialog);
        }
        if consume(sc(ctrl, Key::S)) {
            self.save();
        }
        if consume(sc(ctrl, Key::F)) {
            self.open_find(false);
        }
        if consume(sc(ctrl, Key::H)) {
            self.open_find(true);
        }
        if consume(sc(ctrl, Key::G)) {
            self.goto = Some(String::new());
        }
        if consume(sc(Modifiers::SHIFT, Key::F3)) {
            self.find_next(false);
        }
        if consume(sc(Modifiers::NONE, Key::F3)) {
            self.find_next(true);
        }
        if consume(sc(Modifiers::NONE, Key::F5)) {
            self.insert_time_date();
        }
        if consume(sc(ctrl, Key::Plus)) || consume(sc(ctrl, Key::Equals)) {
            self.zoom_by(10.0);
        }
        if consume(sc(ctrl, Key::Minus)) {
            self.zoom_by(-10.0);
        }
        if consume(sc(ctrl, Key::Num0)) {
            self.s.zoom = 100.0;
        }

        if self.editor_focused() {
            if consume(sc(ctrl, Key::D)) {
                self.edit(editing::duplicate_lines);
            }
            if consume(sc(Modifiers::ALT, Key::ArrowUp)) {
                self.edit(|t, s| editing::move_lines(t, s, true).unwrap_or(s));
            }
            if consume(sc(Modifiers::ALT, Key::ArrowDown)) {
                self.edit(|t, s| editing::move_lines(t, s, false).unwrap_or(s));
            }
        }

        // Ctrl + mouse wheel zoom.
        let z = self.ctx.input(|i| i.zoom_delta());
        if z != 1.0 {
            self.s.zoom = (self.s.zoom * z).clamp(10.0, 500.0);
        }
    }

    /// Takes over typing, Enter, Tab, Backspace, Delete and paste before egui's
    /// TextEdit sees them, so we can do bracket pairing and auto-indent.
    ///
    /// Events are handled in order. As soon as an event that egui itself must
    /// handle shows up (arrow keys, shortcuts, IME...), everything after it is
    /// left to egui too, so keystrokes never get applied out of order.
    fn preprocess_editor_input(&mut self) {
        if !self.editor_focused() || self.confirm.is_some() || self.goto.is_some() {
            return;
        }
        let events = self.ctx.input_mut(|i| std::mem::take(&mut i.events));
        let cfg = self.edit_config();
        let mut sel = self.sel();
        let mut changed = false;
        let mut handed_off = false;
        let mut keep = Vec::with_capacity(events.len());

        for ev in events {
            if handed_off {
                keep.push(ev);
                continue;
            }
            let text = &mut self.doc.text;
            match &ev {
                Event::Text(t) => {
                    if !t.is_empty() && t != "\n" && t != "\r" {
                        sel = editing::type_text(text, sel, t, &cfg);
                        changed = true;
                    }
                    continue;
                }
                Event::Paste(t) => {
                    sel = editing::insert_plain(text, sel, &editing::normalize_newlines(t));
                    changed = true;
                    continue;
                }
                Event::Key { key, pressed: true, modifiers, .. } => {
                    let plain = !modifiers.ctrl && !modifiers.alt && !modifiers.command && !modifiers.mac_cmd;
                    let handled = match key {
                        Key::Enter if plain => Some(editing::newline(text, sel, &cfg)),
                        Key::Tab if plain && modifiers.shift => Some(editing::outdent(text, sel, &cfg)),
                        Key::Tab if plain => Some(editing::tab(text, sel, &cfg)),
                        Key::Backspace if plain => Some(editing::backspace(text, sel, &cfg)),
                        Key::Delete if plain && !modifiers.shift => Some(editing::delete_forward(text, sel)),
                        _ => None,
                    };
                    if let Some(s) = handled {
                        sel = s;
                        changed = true;
                        continue;
                    }
                    let altgr = modifiers.ctrl && modifiers.alt;
                    let nav = matches!(
                        key,
                        Key::ArrowLeft
                            | Key::ArrowRight
                            | Key::ArrowUp
                            | Key::ArrowDown
                            | Key::Home
                            | Key::End
                            | Key::PageUp
                            | Key::PageDown
                            | Key::Backspace
                            | Key::Delete
                            | Key::Enter
                            | Key::Tab
                    );
                    if nav || ((modifiers.ctrl || modifiers.command) && !altgr) {
                        handed_off = true;
                    }
                }
                Event::Cut | Event::Copy | Event::Ime(_) => handed_off = true,
                _ => {}
            }
            keep.push(ev);
        }

        self.ctx.input_mut(|i| {
            keep.append(&mut i.events);
            i.events = keep;
        });
        if changed {
            self.doc.modified = true;
            self.store_sel(sel);
            self.scroll_to_cursor = true;
        }
    }

    fn handle_dropped_files(&mut self) {
        let dropped = self.ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()));
        if let Some(p) = dropped {
            self.request(Pending::OpenPath(p));
        }
    }

    fn handle_close_request(&mut self) {
        if self.ctx.input(|i| i.viewport().close_requested()) && !self.allow_close && self.doc.modified {
            self.ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm = Some(Pending::Exit);
        }
    }

    fn update_title(&mut self) {
        let title = format!("{}{} - {APP_NAME}", if self.doc.modified { "*" } else { "" }, self.doc.display_name());
        if title != self.last_title {
            self.ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }

    // -- UI -----------------------------------------------------------------

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let item = |label: &str, shortcut: &str| Button::new(label.to_owned()).shortcut_text(shortcut.to_owned());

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
            ui.separator();
            if ui.add(item("Exit", "Alt+F4")).clicked() {
                self.request(Pending::Exit);
            }
        });

        ui.menu_button("Edit", |ui| {
            let has_sel = !self.sel().is_empty();
            if ui.add(item("Undo", "Ctrl+Z")).clicked() {
                self.undo_redo(false);
            }
            if ui.add(item("Redo", "Ctrl+Y")).clicked() {
                self.undo_redo(true);
            }
            ui.separator();
            if ui.add_enabled(has_sel, item("Cut", "Ctrl+X")).clicked() {
                self.cut();
            }
            if ui.add_enabled(has_sel, item("Copy", "Ctrl+C")).clicked() {
                self.copy();
                self.focus_editor = true;
            }
            if ui.add(item("Paste", "Ctrl+V")).clicked() {
                self.paste();
            }
            if ui.add_enabled(has_sel, item("Delete", "Del")).clicked() {
                self.edit(|t, s| editing::insert_plain(t, s, ""));
            }
            ui.separator();
            if ui.add(item("Find…", "Ctrl+F")).clicked() {
                self.open_find(false);
            }
            if ui.add(item("Find Next", "F3")).clicked() {
                self.find_next(true);
            }
            if ui.add(item("Find Previous", "Shift+F3")).clicked() {
                self.find_next(false);
            }
            if ui.add(item("Replace…", "Ctrl+H")).clicked() {
                self.open_find(true);
            }
            if ui.add(item("Go To…", "Ctrl+G")).clicked() {
                self.goto = Some(String::new());
            }
            ui.separator();
            if ui.add(item("Select All", "Ctrl+A")).clicked() {
                let n = editing::char_len(&self.doc.text);
                self.select(Sel::new(0, n));
                self.focus_editor = true;
            }
            if ui.add(item("Time/Date", "F5")).clicked() {
                self.insert_time_date();
            }
            ui.separator();
            if ui.add(item("Duplicate Line", "Ctrl+D")).clicked() {
                self.edit(editing::duplicate_lines);
            }
            if ui.add(item("Move Line Up", "Alt+Up")).clicked() {
                self.edit(|t, s| editing::move_lines(t, s, true).unwrap_or(s));
            }
            if ui.add(item("Move Line Down", "Alt+Down")).clicked() {
                self.edit(|t, s| editing::move_lines(t, s, false).unwrap_or(s));
            }
        });

        ui.menu_button("Format", |ui| {
            ui.checkbox(&mut self.s.word_wrap, "Word Wrap");
            if ui.button("Font…").clicked() {
                self.available_fonts = fonts::available();
                self.font_window = true;
            }
            ui.separator();
            ui.label(egui::RichText::new("Code editing").weak());
            ui.checkbox(&mut self.s.auto_pair, "Auto-close brackets and quotes");
            ui.checkbox(&mut self.s.auto_indent, "Auto-indent");
            ui.checkbox(&mut self.s.use_spaces, "Indent with spaces");
            ui.menu_button(format!("Tab width: {}", self.s.tab_width), |ui| {
                for w in [2, 4, 8] {
                    ui.radio_value(&mut self.s.tab_width, w, w.to_string());
                }
            });
            ui.separator();
            ui.menu_button("Line endings", |ui| {
                for le in LineEnding::ALL {
                    if ui.radio(self.doc.line_ending == le, le.label()).clicked() && self.doc.line_ending != le {
                        self.doc.line_ending = le;
                        self.doc.modified = true;
                    }
                }
            });
            ui.menu_button("Encoding", |ui| {
                for enc in Encoding::ALL {
                    if ui.radio(self.doc.encoding == enc, enc.label()).clicked() && self.doc.encoding != enc {
                        self.doc.encoding = enc;
                        self.doc.modified = true;
                    }
                }
            });
        });

        ui.menu_button("View", |ui| {
            ui.menu_button("Zoom", |ui| {
                if ui.add(item("Zoom In", "Ctrl+Plus")).clicked() {
                    self.zoom_by(10.0);
                }
                if ui.add(item("Zoom Out", "Ctrl+Minus")).clicked() {
                    self.zoom_by(-10.0);
                }
                if ui.add(item("Restore Default Zoom", "Ctrl+0")).clicked() {
                    self.s.zoom = 100.0;
                }
            });
            ui.checkbox(&mut self.s.show_status_bar, "Status Bar");
            ui.checkbox(&mut self.s.show_line_numbers, "Line Numbers");
            ui.menu_button("Theme", |ui| {
                let before = self.s.theme;
                ui.radio_value(&mut self.s.theme, Theme::System, "Use system setting");
                ui.radio_value(&mut self.s.theme, Theme::Light, "Light");
                ui.radio_value(&mut self.s.theme, Theme::Dark, "Dark");
                if before != self.s.theme {
                    self.apply_theme();
                }
            });
        });

        ui.menu_button("Help", |ui| {
            if ui.button(format!("About {APP_NAME}")).clicked() {
                self.about = true;
            }
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let sel = self.sel();
        let (line, col) = editing::line_col(&self.doc.text, sel.cursor);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button(self.doc.encoding.label(), |ui| {
                    for enc in Encoding::ALL {
                        if ui.radio(self.doc.encoding == enc, enc.label()).clicked() && self.doc.encoding != enc {
                            self.doc.encoding = enc;
                            self.doc.modified = true;
                        }
                    }
                });
                ui.separator();
                ui.menu_button(self.doc.line_ending.label(), |ui| {
                    for le in LineEnding::ALL {
                        if ui.radio(self.doc.line_ending == le, le.label()).clicked() && self.doc.line_ending != le {
                            self.doc.line_ending = le;
                            self.doc.modified = true;
                        }
                    }
                });
                ui.separator();
                ui.label(format!("{:.0}%", self.s.zoom));
                ui.separator();
                let chars = editing::char_len(&self.doc.text);
                if sel.is_empty() {
                    ui.label(format!("{chars} characters"));
                } else {
                    ui.label(format!("{} of {chars} characters", sel.end() - sel.start()));
                }
                ui.separator();
                ui.label(format!("Ln {line}, Col {col}"));
            });
        });
    }

    fn editor(&mut self, ui: &mut egui::Ui) {
        let font = FontId::new(self.font_px(), FontFamily::Name(fonts::EDITOR_FAMILY.into()));
        let wrap = self.s.word_wrap;

        if let Some(sel) = self.pending_sel.take() {
            self.held_sel = Some(sel);
        }
        if let Some(sel) = self.held_sel {
            self.store_sel(sel);
        }
        if std::mem::take(&mut self.focus_editor) && self.confirm.is_none() && self.goto.is_none() {
            self.ctx.memory_mut(|m| m.request_focus(self.editor_id));
        }

        let bg = ui.visuals().text_edit_bg_color();
        ui.painter().rect_filled(ui.max_rect(), 0.0, bg);

        let gutter_w = if self.s.show_line_numbers {
            let digits = editing::line_count(&self.doc.text).to_string().len().max(2) as f32;
            let digit_w = ui.ctx().fonts_mut(|f| f.glyph_width(&font, '0'));
            digits * digit_w + 18.0
        } else {
            0.0
        };

        let scroll = if wrap { ScrollArea::vertical() } else { ScrollArea::both() };
        scroll.id_salt("editor-scroll").auto_shrink(false).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let gutter_left = ui.cursor().min.x;
                if gutter_w > 0.0 {
                    ui.add_space(gutter_w);
                }

                let text_color = ui.visuals().text_color();
                let layout_font = font.clone();
                let mut layouter = move |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
                    let job = egui::text::LayoutJob::simple(
                        buf.as_str().to_owned(),
                        layout_font.clone(),
                        text_color,
                        if wrap { wrap_width } else { f32::INFINITY },
                    );
                    ui.ctx().fonts_mut(|f| f.layout_job(job))
                };

                let avail = ui.available_size();
                let output = TextEdit::multiline(&mut self.doc.text)
                    .id(self.editor_id)
                    .font(font.clone())
                    .frame(Frame::NONE.inner_margin(Margin::symmetric(8, 6)))
                    .lock_focus(true)
                    .desired_width(if wrap { f32::INFINITY } else { avail.x })
                    .min_size(avail)
                    .layouter(&mut layouter)
                    .show(ui);

                if output.response.response.changed() {
                    self.doc.modified = true;
                }
                let galley = &output.galley;
                let origin = output.galley_pos;
                let has_focus = output.response.response.has_focus();
                let range = match self.held_sel {
                    Some(sel) if !has_focus => Some(CCursorRange {
                        primary: CCursor::new(sel.cursor),
                        secondary: CCursor::new(sel.anchor),
                        h_pos: None,
                    }),
                    _ => output.state.cursor.char_range(),
                };
                if has_focus {
                    self.held_sel = None;
                }

                // Keep the caret (or a Find result) on screen.
                if std::mem::take(&mut self.scroll_to_cursor)
                    && let Some(r) = range
                {
                    let rect = galley.pos_from_cursor(r.primary).translate(origin.to_vec2());
                    ui.scroll_to_rect(rect.expand2(vec2(4.0, 12.0)), None);
                }

                // egui only draws the selection while the editor has focus. Draw it ourselves
                // otherwise, so Find results stay visible while the Find window is active.
                if !has_focus
                    && let Some(r) = range
                    && !r.is_empty()
                {
                    let [a, b] = r.sorted_cursors();
                    let ra = galley.pos_from_cursor(a);
                    let rb = galley.pos_from_cursor(b);
                    let color = ui.visuals().selection.bg_fill.gamma_multiply(0.6);
                    for row in &galley.rows {
                        let rr = row.rect();
                        if rr.max.y <= ra.min.y + 0.5 || rr.min.y >= rb.max.y - 0.5 {
                            continue;
                        }
                        let left = if (rr.min.y - ra.min.y).abs() < 0.5 { ra.min.x } else { rr.min.x };
                        let right = if (rr.min.y - rb.min.y).abs() < 0.5 { rb.min.x } else { rr.max.x + 4.0 };
                        let r = Rect::from_min_max(pos2(left, rr.min.y), pos2(right, rr.max.y)).translate(origin.to_vec2());
                        ui.painter().rect_filled(r, 0.0, color);
                    }
                }

                // Line numbers.
                if gutter_w > 0.0 {
                    let clip = ui.clip_rect();
                    let painter = ui.painter();
                    let total_h = (galley.rect.height() + 8.0).max(clip.height());
                    let gutter =
                        Rect::from_min_size(pos2(gutter_left, origin.y - 4.0), vec2(gutter_w - 6.0, total_h.max(clip.max.y - origin.y)));
                    painter.rect_filled(gutter, 0.0, ui.visuals().faint_bg_color);
                    let current_line = range.map_or(1, |r| editing::line_col(&self.doc.text, r.primary.index.0).0);
                    let weak = ui.visuals().weak_text_color();
                    let strong = ui.visuals().strong_text_color();
                    let mut line = 1;
                    let mut starts_line = true;
                    for row in &galley.rows {
                        if starts_line {
                            let y = origin.y + row.pos.y;
                            if y > clip.max.y {
                                break;
                            }
                            if y + row.row.size.y >= clip.min.y {
                                painter.text(
                                    pos2(gutter.right() - 6.0, y),
                                    Align2::RIGHT_TOP,
                                    line.to_string(),
                                    font.clone(),
                                    if line == current_line { strong } else { weak },
                                );
                            }
                            line += 1;
                        }
                        starts_line = row.ends_with_newline;
                    }
                }
            });
        });
    }

    fn find_window(&mut self) {
        if !self.find.open {
            return;
        }
        #[derive(PartialEq)]
        enum Act {
            None,
            Next,
            Prev,
            Replace,
            ReplaceAll,
        }
        let mut act = Act::None;
        let mut open = true;
        let title = if self.find.replace { "Replace" } else { "Find" };
        egui::Window::new(title)
            .id(Id::unique("find-window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::RIGHT_TOP, vec2(-16.0, 40.0))
            .show(&self.ctx.clone(), |ui| {
                egui::Grid::new("find-grid").num_columns(2).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
                    ui.label("Find what:");
                    let r = ui.add(TextEdit::singleline(&mut self.find.needle).desired_width(220.0));
                    if std::mem::take(&mut self.find.focus_field) {
                        r.request_focus();
                    }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        act = Act::Next;
                        r.request_focus();
                    }
                    ui.end_row();
                    if self.find.replace {
                        ui.label("Replace with:");
                        ui.add(TextEdit::singleline(&mut self.find.replacement).desired_width(220.0));
                        ui.end_row();
                    }
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.s.match_case, "Match case");
                    ui.checkbox(&mut self.s.wrap_around, "Wrap around");
                });
                ui.horizontal(|ui| {
                    if ui.button("Find Next").clicked() {
                        act = Act::Next;
                    }
                    if ui.button("Find Previous").clicked() {
                        act = Act::Prev;
                    }
                    if self.find.replace {
                        if ui.button("Replace").clicked() {
                            act = Act::Replace;
                        }
                        if ui.button("Replace All").clicked() {
                            act = Act::ReplaceAll;
                        }
                    } else if ui.button("Replace…").clicked() {
                        self.find.replace = true;
                    }
                });
                if !self.find.message.is_empty() {
                    ui.label(egui::RichText::new(&self.find.message).color(ui.visuals().warn_fg_color));
                }
            });
        match act {
            Act::Next => {
                self.find_next(true);
            }
            Act::Prev => {
                self.find_next(false);
            }
            Act::Replace => self.replace_one(),
            Act::ReplaceAll => self.replace_all(),
            Act::None => {}
        }
        let esc = self.ctx.input(|i| i.key_pressed(Key::Escape));
        if !open || (esc && !self.editor_focused()) {
            self.find.open = false;
            self.focus_editor = true;
        }
    }

    fn goto_dialog(&mut self) {
        let Some(mut input) = self.goto.take() else { return };
        let max = editing::line_count(&self.doc.text);
        let mut done = false;
        let mut cancel = false;
        let first_frame = input.is_empty() && !self.ctx.memory(|m| m.has_focus(Id::unique("goto-field")));
        let resp = Modal::new(Id::unique("goto-modal")).show(&self.ctx.clone(), |ui| {
            ui.set_width(260.0);
            ui.heading("Go To Line");
            ui.add_space(6.0);
            ui.label(format!("Line number (1 – {max}):"));
            let r = ui.add(TextEdit::singleline(&mut input).id(Id::unique("goto-field")).desired_width(f32::INFINITY));
            if first_frame {
                r.request_focus();
            }
            input.retain(|c| c.is_ascii_digit());
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                done = true;
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Go To").clicked() {
                    done = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if resp.should_close() {
            cancel = true;
        }
        if done {
            if let Ok(n) = input.parse::<usize>()
                && (1..=max).contains(&n)
            {
                let i = editing::line_to_index(&self.doc.text, n);
                self.select(Sel::caret(i));
                self.focus_editor = true;
                return;
            }
            self.goto = Some(input);
            self.error = Some(format!("The line number is beyond the total number of lines ({max})."));
            return;
        }
        if cancel {
            self.focus_editor = true;
        } else {
            self.goto = Some(input);
        }
    }

    fn confirm_dialog(&mut self) {
        let Some(action) = self.confirm.clone() else { return };
        let name = self.doc.path.as_ref().map_or_else(|| "Untitled".to_owned(), |p| p.display().to_string());
        #[derive(PartialEq)]
        enum Choice {
            None,
            Save,
            Discard,
            Cancel,
        }
        let mut choice = Choice::None;
        let resp = Modal::new(Id::unique("confirm-modal")).show(&self.ctx.clone(), |ui| {
            ui.set_max_width(420.0);
            ui.heading(APP_NAME);
            ui.add_space(6.0);
            ui.label(format!("Do you want to save changes to {name}?"));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    choice = Choice::Save;
                }
                if ui.button("Don't Save").clicked() {
                    choice = Choice::Discard;
                }
                if ui.button("Cancel").clicked() {
                    choice = Choice::Cancel;
                }
            });
        });
        if resp.should_close() && choice == Choice::None {
            choice = Choice::Cancel;
        }
        match choice {
            Choice::None => {}
            Choice::Cancel => {
                self.confirm = None;
                self.focus_editor = true;
            }
            Choice::Discard => {
                self.confirm = None;
                self.perform(action);
            }
            Choice::Save => {
                self.confirm = None;
                if self.save() {
                    self.perform(action);
                }
            }
        }
    }

    fn error_dialog(&mut self) {
        let Some(msg) = self.error.clone() else { return };
        let mut close = false;
        let resp = Modal::new(Id::unique("error-modal")).show(&self.ctx.clone(), |ui| {
            ui.set_max_width(420.0);
            ui.heading(APP_NAME);
            ui.add_space(6.0);
            ui.label(msg);
            ui.add_space(10.0);
            if ui.button("OK").clicked() {
                close = true;
            }
        });
        if close || resp.should_close() {
            self.error = None;
        }
    }

    fn font_dialog(&mut self) {
        if !self.font_window {
            return;
        }
        let mut open = true;
        let mut new_font: Option<String> = None;
        egui::Window::new("Font")
            .id(Id::unique("font-window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(&self.ctx.clone(), |ui| {
                egui::Grid::new("font-grid").num_columns(2).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
                    ui.label("Font:");
                    let shown = Path::new(&self.s.font_name)
                        .file_name()
                        .filter(|_| self.s.font_name.contains(['\\', '/']))
                        .map_or_else(|| self.s.font_name.clone(), |n| n.to_string_lossy().into_owned());
                    egui::ComboBox::from_id_salt("font-combo").selected_text(shown).width(200.0).show_ui(ui, |ui| {
                        for f in &self.available_fonts {
                            if ui.selectable_label(*f == self.s.font_name, f).clicked() {
                                new_font = Some(f.clone());
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("");
                    if ui.button("Browse for a font file…").clicked()
                        && let Some(p) = rfd::FileDialog::new().add_filter("Fonts", &["ttf", "otf", "ttc"]).pick_file()
                    {
                        new_font = Some(p.display().to_string());
                    }
                    ui.end_row();
                    ui.label("Size:");
                    ui.add(egui::Slider::new(&mut self.s.font_size, 8.0..=48.0).step_by(1.0).suffix(" px"));
                    ui.end_row();
                });
                ui.add_space(6.0);
                let preview = FontId::new(self.font_px(), FontFamily::Name(fonts::EDITOR_FAMILY.into()));
                Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(300.0);
                    ui.label(egui::RichText::new("AaBbYyZz 0123 {}()[] \"quotes\"").font(preview));
                });
            });
        if let Some(f) = new_font {
            self.s.font_name = f;
            self.apply_font();
        }
        if !open {
            self.font_window = false;
            self.focus_editor = true;
        }
    }

    fn about_dialog(&mut self) {
        if !self.about {
            return;
        }
        let mut open = true;
        egui::Window::new(format!("About {APP_NAME}"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(&self.ctx.clone(), |ui| {
                ui.heading(format!("{APP_NAME} {}", env!("CARGO_PKG_VERSION")));
                ui.label("A lightweight Notepad alternative written in Rust.");
                ui.add_space(6.0);
                ui.label("Code helpers: auto-closing brackets and quotes, auto-indent,");
                ui.label("Tab / Shift+Tab on selections, Ctrl+D duplicate line, Alt+↑/↓ move line.");
            });
        if !open {
            self.about = false;
        }
    }
}

impl eframe::App for NoteApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.handle_close_request();
        self.handle_dropped_files();
        if self.confirm.is_none() && self.goto.is_none() && self.error.is_none() {
            self.handle_shortcuts();
        }
        self.preprocess_editor_input();

        Panel::top("menu-bar").show(ui, |ui| {
            MenuBar::new().ui(ui, |ui| self.menu_bar(ui));
        });
        if self.s.show_status_bar {
            Panel::bottom("status-bar").show(ui, |ui| self.status_bar(ui));
        }
        CentralPanel::no_frame().show(ui, |ui| self.editor(ui));

        self.find_window();
        self.font_dialog();
        self.about_dialog();
        self.goto_dialog();
        self.confirm_dialog();
        self.error_dialog();
        self.update_title();
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.s);
    }
}
