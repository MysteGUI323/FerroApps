//! Dialog boxes and the find bar.

use std::time::{Duration, Instant};

use eframe::egui::{self, ComboBox, DragValue, Grid, Id, Key, Modal, TextEdit, Ui};

use crate::app::{APP_NAME, App, Pending, letter_paper};
use crate::edit::{Pos, pos};
use crate::model::*;
use crate::recovery;
use crate::spell::Miss;

#[derive(Default)]
pub enum Dialog {
    #[default]
    None,
    Confirm(Pending),
    Error(String),
    /// Saving would drop content of the original file.
    Lost,
    /// Saving would replace what another program saved.
    Outside,
    Link { url: String, had: bool },
    Page(PageSetup),
    Paragraph(ParaProps),
    Recover,
    Shortcuts,
    About,
}

#[derive(Default)]
pub struct FindState {
    pub open: bool,
    replace: bool,
    needle: String,
    with: String,
    message: String,
    focus: bool,
}

/// A mistake somewhere in the part being edited.
#[derive(Clone)]
pub struct Mistake {
    pub from: Pos,
    pub to: Pos,
    pub word: String,
    pub repeated: bool,
}

/// The bar that goes through the mistakes one by one.
#[derive(Default)]
pub struct SpellBar {
    pub open: bool,
    pub at: Option<Mistake>,
    message: &'static str,
}

impl App {
    pub fn dialog_open(&self) -> bool {
        !matches!(self.dialog, Dialog::None)
    }

    pub fn link_dialog(&mut self) {
        let link = self.ed.link_at(self.ed.sel.head).and_then(|(a, _)| self.ed.para(a.para).chars[a.off].s.link.clone());
        let had = link.is_some();
        // A selected address is most likely the link itself.
        let text = self.ed.selected_text();
        let guess = if text.starts_with("http") || text.starts_with("www.") { text } else { String::new() };
        self.dialog = Dialog::Link { url: link.map_or(guess, |l| l.to_string()), had };
    }

    pub fn paragraph_dialog(&mut self) {
        self.dialog = Dialog::Paragraph(self.ed.para(self.ed.sel.head.para).props.clone());
    }

    pub fn dialogs(&mut self) {
        let mut dialog = std::mem::take(&mut self.dialog);
        if matches!(dialog, Dialog::None) {
            return;
        }
        let mut close = false;
        let ctx = self.ctx.clone();
        let modal = Modal::new(Id::unique("dialog")).show(&ctx, |ui| {
            ui.set_max_width(460.0);
            match &mut dialog {
                Dialog::None => {}
                Dialog::Confirm(action) => {
                    ui.heading(APP_NAME);
                    ui.add_space(6.0);
                    ui.label(format!("Do you want to save changes to {}?", self.display_name()));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked() {
                            close = true;
                            self.save_then(action.clone());
                        }
                        if ui.button("Don't Save").clicked() {
                            close = true;
                            self.perform(action.clone());
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Error(msg) => {
                    ui.heading(APP_NAME);
                    ui.add_space(6.0);
                    ui.label(msg.as_str());
                    ui.add_space(10.0);
                    close = ui.button("OK").clicked() || ui.input(|i| i.key_pressed(Key::Enter));
                }
                Dialog::Lost => {
                    ui.heading("Some content can't be kept");
                    ui.add_space(6.0);
                    ui.label(format!("If you save over {}, it loses:", self.display_name()));
                    for l in &self.lost {
                        ui.label(format!("  •  {l}"));
                    }
                    ui.add_space(4.0);
                    ui.label("Saving a copy leaves the original as it is.");
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Save a Copy…").clicked() {
                            close = true;
                            self.save_as();
                        }
                        if ui.button("Save Anyway").clicked() {
                            close = true;
                            self.save_anyway();
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                            self.cancel_save();
                        }
                    });
                }
                Dialog::Outside => {
                    ui.heading("Changed by another program");
                    ui.add_space(6.0);
                    ui.label(format!("{} is not the version you opened any more.", self.display_name()));
                    ui.label("Saving over it removes the other changes.");
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Save a Copy…").clicked() {
                            close = true;
                            self.save_as();
                        }
                        if ui.button("Save Over It").clicked() {
                            close = true;
                            self.save_over();
                        }
                        if ui.button("Load That Version").clicked() {
                            close = true;
                            self.cancel_save();
                            self.load_outside(true);
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                            self.cancel_save();
                        }
                    });
                }
                Dialog::Link { url, had } => {
                    ui.heading("Link");
                    ui.add_space(6.0);
                    let field = ui.add(TextEdit::singleline(url).hint_text("https://").desired_width(400.0));
                    if ui.memory(|m| m.focused().is_none()) {
                        field.request_focus();
                    }
                    let enter = ui.input(|i| i.key_pressed(Key::Enter));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() || enter {
                            close = true;
                            self.ed.set_link(&full_address(url.trim()));
                        }
                        if *had && ui.button("Remove Link").clicked() {
                            close = true;
                            self.ed.set_link("");
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Page(p) => {
                    ui.heading("Page Setup");
                    ui.add_space(6.0);
                    page_form(ui, p);
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            close = true;
                            self.ed.set_page(*p);
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Paragraph(p) => {
                    ui.heading("Paragraph");
                    ui.add_space(6.0);
                    para_form(ui, p);
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            close = true;
                            self.ed.format_paras(|q| {
                                (q.left, q.right, q.first) = (p.left, p.right, p.first);
                                (q.before, q.after, q.line) = (p.before, p.after, p.line);
                                (q.keep_next, q.page_break_before) = (p.keep_next, p.page_break_before);
                            });
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Recover => close = self.recover_form(ui),
                Dialog::Shortcuts => {
                    ui.heading("Keyboard Shortcuts");
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                        Grid::new("keys").num_columns(2).spacing([24.0, 4.0]).striped(true).show(ui, |ui| {
                            for (k, what) in SHORTCUTS {
                                ui.strong(k);
                                ui.label(what);
                                ui.end_row();
                            }
                        });
                    });
                    ui.add_space(10.0);
                    close = ui.button("Close").clicked();
                }
                Dialog::About => {
                    ui.heading(format!("{APP_NAME} {}", env!("CARGO_PKG_VERSION")));
                    ui.label("A lightweight word processor for Word documents, written in Rust.");
                    ui.add_space(10.0);
                    close = ui.button("Close").clicked();
                }
            }
        });
        // Recovered work needs an answer; everything else can be dismissed with Escape.
        if modal.should_close() && !close && !matches!(dialog, Dialog::Recover) {
            close = true;
            self.cancel_save();
        }
        if close {
            self.view.focus = true;
        }
        // Closing one dialog may have opened the next; don't overwrite that.
        if !close && !self.dialog_open() {
            self.dialog = dialog;
        }
    }

    fn recover_form(&mut self, ui: &mut Ui) -> bool {
        ui.heading("Unsaved work was found");
        ui.add_space(6.0);
        ui.label("FerroDoc closed unexpectedly last time. These documents had changes that weren't saved:");
        ui.add_space(6.0);
        let mut open = None;
        let mut drop = None;
        for (i, f) in self.found.iter().enumerate() {
            ui.horizontal(|ui| {
                if ui.button("Open").clicked() {
                    open = Some(i);
                }
                if ui.button("Delete").clicked() {
                    drop = Some(i);
                }
                ui.label(f.info.path.as_ref().map_or("Untitled".to_owned(), |p| p.display().to_string()));
            });
        }
        ui.add_space(10.0);
        let later = ui.button("Decide later").on_hover_text("Asks again the next time FerroDoc starts").clicked();
        if let Some(i) = drop {
            recovery::discard(&self.found.remove(i).file);
        }
        if let Some(i) = open {
            let f = self.found.remove(i);
            self.recover(&f);
        }
        later || open.is_some() || self.found.is_empty()
    }

    // -- find ----------------------------------------------------------------

    pub fn open_find(&mut self, replace: bool) {
        let text = self.ed.selected_text();
        if !text.is_empty() && !text.contains('\n') {
            self.find.needle = text;
        }
        (self.find.open, self.find.replace, self.find.focus) = (true, replace, true);
        self.find.message.clear();
    }

    pub fn find_step(&mut self, forward: bool) {
        if self.find.needle.is_empty() {
            return self.open_find(false);
        }
        let found = self.ed.find_next(&self.find.needle, self.s.match_case, forward);
        self.report(found);
    }

    fn report(&mut self, found: bool) {
        self.find.message = match found {
            true => {
                let all = self.ed.find_all(&self.find.needle, self.s.match_case);
                let at = all.iter().position(|m| *m == self.ed.sel.range()).map_or(0, |i| i + 1);
                format!("{at} of {}", all.len())
            }
            false => "Not found".into(),
        };
        self.view.reveal = true;
    }

    pub fn find_bar(&mut self, ui: &mut Ui) {
        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            let field = ui.add(TextEdit::singleline(&mut self.find.needle).hint_text("Find").desired_width(200.0));
            if std::mem::take(&mut self.find.focus) {
                field.request_focus();
            }
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if enter {
                field.request_focus();
                self.find_step(!ui.input(|i| i.modifiers.shift));
            }
            if field.changed() && !self.find.needle.is_empty() {
                // Search from where the selection starts, so typing on refines the same match.
                let from = self.ed.sel.range().0;
                self.ed.go(from, false);
                let found = self.ed.find_next(&self.find.needle, self.s.match_case, true);
                self.report(found);
            }
            if ui.button("Previous").clicked() {
                self.find_step(false);
            }
            if ui.button("Next").clicked() {
                self.find_step(true);
            }
            ui.checkbox(&mut self.s.match_case, "Match case");
            if self.find.replace {
                ui.separator();
                ui.add(TextEdit::singleline(&mut self.find.with).hint_text("Replace with").desired_width(200.0));
                if ui.button("Replace").clicked() && !self.find.needle.is_empty() {
                    let found = self.ed.replace_next(&self.find.needle, &self.find.with, self.s.match_case);
                    self.report(found);
                }
                if ui.button("Replace All").clicked() {
                    let n = self.ed.replace_all(&self.find.needle, &self.find.with, self.s.match_case);
                    self.find.message = format!("{n} replaced");
                }
            }
            ui.label(&self.find.message);
            let escape = ui.input(|i| i.key_pressed(Key::Escape)) && !self.dialog_open();
            if ui.button("Close").clicked() || escape {
                self.find.open = false;
                self.view.focus = true;
            }
        });
        ui.add_space(3.0);
    }
}

impl App {
    pub fn mistake(&self, para: usize, m: &Miss) -> Mistake {
        let word = self.ed.para(para).chars[m.start..m.end].iter().map(|c| c.c).collect();
        Mistake { from: pos(para, m.start), to: pos(para, m.end), word, repeated: m.repeated }
    }

    /// Select the next mistake after the cursor, starting over at the end.
    pub fn next_mistake(&mut self) {
        self.spell_bar = SpellBar { open: true, at: None, message: "" };
        let here = self.ed.sel.range().1;
        let paras = self.ed.doc.story(self.ed.part).paras.clone();
        let end = Instant::now() + Duration::from_secs(3);
        // The paragraph with the cursor comes first for what follows the cursor, and last for the rest.
        for k in 0..=paras.len() {
            let i = (here.para + k) % paras.len();
            if self.speller.misses(&paras[i]).is_none() {
                self.speller.settle(end.saturating_duration_since(Instant::now()));
            }
            let Some(found) = self.speller.misses(&paras[i]) else {
                self.spell_bar.message = "Still checking. Try again in a moment.";
                return;
            };
            if let Some(m) = found.iter().find(|m| k > 0 || m.start >= here.off) {
                let m = self.mistake(i, m);
                self.ed.select(m.from, m.to);
                self.spell_bar.at = Some(m);
                self.touched();
                return;
            }
        }
        self.spell_bar.message = match self.speller.languages.is_empty() {
            true => "Windows has no spelling dictionary installed.",
            false => "No mistakes found.",
        };
    }

    /// Put `text` in place of the word; a word that stands there twice loses the second one.
    pub fn correct(&mut self, m: &Mistake, text: Option<&str>) {
        self.ed.select(m.from, m.to);
        match text {
            Some(t) => self.ed.type_text(t),
            None => {
                let before = m.from.off.checked_sub(1).map(|o| pos(m.from.para, o));
                if let Some(b) = before.filter(|b| self.ed.para(b.para).chars[b.off].c == ' ') {
                    self.ed.select(b, m.to);
                }
                self.ed.backspace(false);
            }
        }
        self.touched();
    }

    pub fn spelling_bar(&mut self, ui: &mut Ui) {
        // Editing or clicking elsewhere leaves the word behind; the bar then waits for Next.
        let at = self.spell_bar.at.clone().filter(|m| self.ed.sel.range() == (m.from, m.to) && self.ed.selected_text() == m.word);
        let mut next = false;
        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            if let Some(m) = &at {
                if m.repeated {
                    ui.label(format!("“{}” is there twice", m.word));
                    if ui.button("Delete one").clicked() {
                        self.correct(m, None);
                        next = true;
                    }
                } else {
                    ui.strong(&m.word);
                    let list = self.speller.suggestions(&m.word);
                    if list.as_ref().is_some_and(|l| l.is_empty()) {
                        ui.label("No suggestions");
                    }
                    for s in list.iter().flatten().take(5) {
                        if ui.button(s).clicked() {
                            self.correct(m, Some(s));
                            next = true;
                        }
                    }
                    ui.separator();
                    if ui.button("Ignore All").on_hover_text("Until FerroDoc closes").clicked() {
                        self.speller.accept(&m.word, false);
                        next = true;
                    }
                    if ui.button("Add to Dictionary").on_hover_text("Adds it to your Windows dictionary").clicked() {
                        self.speller.accept(&m.word, true);
                        next = true;
                    }
                }
            } else {
                ui.label(self.spell_bar.message);
            }
            next |= ui.button("Next Mistake").on_hover_text("F7").clicked();
            let escape = ui.input(|i| i.key_pressed(Key::Escape)) && !self.dialog_open();
            if ui.button("Close Spelling").clicked() || escape {
                self.spell_bar = SpellBar::default();
                self.view.focus = true;
            }
        });
        ui.add_space(3.0);
        if next {
            self.next_mistake();
        }
    }
}

fn full_address(url: &str) -> String {
    if url.is_empty() || url.contains(':') {
        url.to_owned()
    } else if url.contains('@') {
        format!("mailto:{url}")
    } else {
        format!("https://{url}")
    }
}

/// A length field in the unit this region uses for paper.
fn length(ui: &mut Ui, v: &mut f32, range: std::ops::RangeInclusive<f32>) {
    let (k, unit, speed) = if letter_paper() { (72.0, " in", 0.02) } else { (72.0 / 2.54, " cm", 0.05) };
    let mut shown = *v / k;
    let d = DragValue::new(&mut shown).speed(speed).max_decimals(2).suffix(unit).range(range.start() / k..=range.end() / k);
    if ui.add(d).changed() {
        // Whole twentieths of a point, which is what the file stores.
        *v = (shown * k * 20.0).round() / 20.0;
    }
}

const PAPERS: [(&str, f32, f32); 5] =
    [("A4", A4.0, A4.1), ("Letter", LETTER.0, LETTER.1), ("Legal", 612.0, 1008.0), ("A3", 841.9, 1190.6), ("A5", 419.6, 595.3)];

fn page_form(ui: &mut Ui, p: &mut PageSetup) {
    let wide = p.w > p.h;
    let (short, long) = (p.w.min(p.h), p.w.max(p.h));
    let known = PAPERS.iter().find(|q| (q.1 - short).abs() < 1.0 && (q.2 - long).abs() < 1.0);
    Grid::new("page").num_columns(4).spacing([12.0, 6.0]).show(ui, |ui| {
        ui.label("Paper");
        ComboBox::from_id_salt("paper").selected_text(known.map_or("Custom", |k| k.0)).show_ui(ui, |ui| {
            for q in PAPERS {
                if ui.selectable_label(known.is_some_and(|k| k.0 == q.0), q.0).clicked() {
                    (p.w, p.h) = if wide { (q.2, q.1) } else { (q.1, q.2) };
                }
            }
        });
        let mut turned = wide;
        ui.radio_value(&mut turned, false, "Portrait");
        ui.radio_value(&mut turned, true, "Landscape");
        if turned != wide {
            std::mem::swap(&mut p.w, &mut p.h);
        }
        ui.end_row();
        ui.label("Width");
        length(ui, &mut p.w, 72.0..=1584.0);
        ui.label("Height");
        length(ui, &mut p.h, 72.0..=1584.0);
        ui.end_row();
        let (mw, mh) = (p.w * 0.45, p.h * 0.45);
        for (a, x, b, y, max) in [("Top margin", 0, "Bottom margin", 1, mh), ("Left margin", 2, "Right margin", 3, mw), ("Header from edge", 4, "Footer from edge", 5, mh)] {
            for (name, i) in [(a, x), (b, y)] {
                ui.label(name);
                let v = [&mut p.top, &mut p.bottom, &mut p.left, &mut p.right, &mut p.header, &mut p.footer].into_iter().nth(i).unwrap();
                *v = v.min(max);
                length(ui, v, 0.0..=max);
            }
            ui.end_row();
        }
    });
}

fn para_form(ui: &mut Ui, p: &mut ParaProps) {
    Grid::new("para").num_columns(4).spacing([12.0, 6.0]).show(ui, |ui| {
        ui.label("Left indent");
        length(ui, &mut p.left, 0.0..=400.0);
        ui.label("Right indent");
        length(ui, &mut p.right, 0.0..=400.0);
        ui.end_row();
        ui.label("First line");
        length(ui, &mut p.first, -200.0..=200.0);
        ui.end_row();
        ui.label("Space before");
        ui.add(DragValue::new(&mut p.before).range(0.0..=200.0).speed(0.5).suffix(" pt"));
        ui.label("Space after");
        ui.add(DragValue::new(&mut p.after).range(0.0..=200.0).speed(0.5).suffix(" pt"));
        ui.end_row();
        ui.label("Line spacing");
        let names = ["Multiple", "Exactly", "At least"];
        let mut kind = match p.line {
            LineSpacing::Multiple(_) => 0,
            LineSpacing::Exact(_) => 1,
            LineSpacing::AtLeast(_) => 2,
        };
        let old = kind;
        ComboBox::from_id_salt("line").selected_text(names[kind]).show_ui(ui, |ui| {
            names.iter().enumerate().for_each(|(i, n)| _ = ui.selectable_value(&mut kind, i, *n));
        });
        if kind != old {
            p.line = [LineSpacing::Multiple(1.0), LineSpacing::Exact(14.0), LineSpacing::AtLeast(14.0)][kind];
        }
        match &mut p.line {
            LineSpacing::Multiple(v) => _ = ui.add(DragValue::new(v).range(0.5..=10.0).speed(0.01).max_decimals(2)),
            LineSpacing::Exact(v) | LineSpacing::AtLeast(v) => {
                _ = ui.add(DragValue::new(v).range(1.0..=400.0).speed(0.2).suffix(" pt"));
            }
        }
        ui.end_row();
    });
    ui.checkbox(&mut p.keep_next, "Keep on the same page as the next paragraph");
    ui.checkbox(&mut p.page_break_before, "Start on a new page");
}

const SHORTCUTS: [(&str, &str); 31] = [
    ("Ctrl+N / Ctrl+Shift+N", "New document / new window"),
    ("Ctrl+O", "Open"),
    ("Ctrl+S / Ctrl+Shift+S", "Save / Save As"),
    ("Ctrl+P", "Print"),
    ("Ctrl+Z / Ctrl+Y", "Undo / Redo"),
    ("Ctrl+F / Ctrl+H", "Find / Replace"),
    ("F3 / Shift+F3", "Next / previous match"),
    ("F7", "Check spelling"),
    ("Ctrl+B, Ctrl+I, Ctrl+U", "Bold, italic, underline"),
    ("Ctrl+Shift+> / Ctrl+Shift+<", "Larger / smaller text"),
    ("Ctrl+= / Ctrl+Shift+=", "Subscript / superscript"),
    ("Ctrl+Space", "Clear formatting"),
    ("Ctrl+Alt+1, 2, 3 / Ctrl+Alt+0", "Heading 1, 2, 3 / normal text"),
    ("Ctrl+L, E, R, J", "Align left, centre, right, justify"),
    ("Ctrl+1, 5, 2", "Line spacing 1, 1.5, 2"),
    ("Ctrl+Shift+L", "Bulleted list"),
    ("Ctrl+M / Ctrl+Shift+M", "More / less indent"),
    ("Tab / Shift+Tab", "List level, or next / previous table cell"),
    ("Ctrl+K", "Link"),
    ("Ctrl+Click", "Open a link"),
    ("Ctrl+Enter", "Page break"),
    ("Shift+Enter", "New line in the same paragraph"),
    ("Alt+Shift+D", "Insert today's date"),
    ("Ctrl+Left / Right", "Move by word"),
    ("Home / End", "Start / end of the line"),
    ("Ctrl+Home / Ctrl+End", "Start / end of the document"),
    ("Ctrl+Backspace / Ctrl+Delete", "Delete a word"),
    ("Double-click / triple-click", "Select a word / paragraph"),
    ("Double-click the top or bottom margin", "Edit the header or footer"),
    ("Esc", "Back from the header or footer"),
    ("Ctrl+Mouse wheel", "Zoom"),
];
