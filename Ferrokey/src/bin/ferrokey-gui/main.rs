//! ferrokey desktop app. Same vault and auto-type engine as the CLI.
#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

mod agent;
mod core;
mod ipc;
mod phone;
mod tray;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, Key, Layout, Modifiers, RichText, TextEdit};
use uuid::Uuid;
use zeroize::Zeroizing;

use ferrokey::autotype;
use ferrokey::config::Config;
use ferrokey::daemon::{parse_hotkey, suggested_rule};
use ferrokey::entry::{DEFAULT_SEQUENCE, Entry, MatchRule, now_secs};
use ferrokey::generate_password;
use ferrokey::import;
use ferrokey::matcher;
use ferrokey::vault::Vault;
use ferrokey::window::{self, ActiveWindow};

use crate::agent::pretty_hotkey;
use crate::core::{AppEvent, Core};
use crate::ipc::ToAgent;

const ROW_H: f32 = 22.0;

fn main() {
    if std::env::args().any(|a| a == "--window") {
        run_window(); // the window process, started by the background process
        return;
    }
    // The background process: tray icon + hotkey, a few MB of memory.
    let agent = agent::Agent::new();
    if !tray::single_instance(agent.sender()) {
        return; // already running: the other copy opens its window
    }
    // `--tray` (used by "Start with Windows") starts without opening the window.
    agent.run(std::env::args().any(|a| a == "--tray"));
}

/// The window. Closing it ends this process, so all its memory goes back to the system.
fn run_window() {
    let core = Core::connect();
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ferrokey")
            .with_inner_size([860.0, 540.0])
            .with_min_inner_size([620.0, 380.0])
            .with_icon(app_icon()),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let _ = eframe::run_native("ferrokey", opts, Box::new(move |cc| Ok(Box::new(App::new(cc, core)))));
}

/// The icon for the window's title bar and the taskbar.
fn app_icon() -> egui::IconData {
    decode_icon(include_bytes!("../../../assets/icon.png"))
}

/// The same icon, small, for the tray.
pub fn tray_icon() -> egui::IconData {
    decode_icon(include_bytes!("../../../assets/tray.png"))
}

fn decode_icon(png: &[u8]) -> egui::IconData {
    eframe::icon_data::from_png_bytes(png).expect("the built-in icon is a valid PNG")
}

/// Editable copy of an entry. Secrets are wiped when it's dropped.
struct Draft {
    id: Uuid,
    is_new: bool,
    title: String,
    username: String,
    email: String,
    password: Zeroizing<String>,
    urls: String,
    group: String,
    totp: Zeroizing<String>,
    notes: Zeroizing<String>,
    sequence: String,
    rules: Vec<MatchRule>,
    dirty: bool,
}

impl Draft {
    fn from_entry(e: &Entry) -> Self {
        Self {
            id: e.id,
            is_new: false,
            title: e.title.clone(),
            username: e.username.clone(),
            email: e.email.clone(),
            password: Zeroizing::new(e.password.clone()),
            urls: e.urls.join("\n"),
            group: e.group.clone(),
            totp: Zeroizing::new(e.totp.clone()),
            notes: Zeroizing::new(e.notes.clone()),
            sequence: e.sequence.clone().unwrap_or_default(),
            rules: e.rules.clone(),
            dirty: false,
        }
    }

    fn apply_to(&self, e: &mut Entry) {
        e.title = if self.title.trim().is_empty() { "(untitled)".into() } else { self.title.trim().into() };
        e.username = self.username.trim().into();
        e.email = self.email.trim().into();
        e.password = self.password.to_string();
        e.urls = self.urls.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect();
        e.group = self.group.trim().into();
        e.totp = self.totp.trim().into();
        e.notes = self.notes.to_string();
        let seq = self.sequence.trim();
        e.sequence = if seq.is_empty() || seq == DEFAULT_SEQUENCE { None } else { Some(seq.into()) };
        e.rules = self.rules.clone();
        e.touch();
    }
}

/// The hotkey was pressed and we need the user to choose an entry.
struct Picker {
    target: ActiveWindow,
    query: String,
    /// Entries suggested by the matcher (empty = nothing matched).
    suggested: Vec<usize>,
    highlight: usize,
    remember: bool,
    focus_search: bool,
}

/// Shown after an import, so the user can delete the plain-text export.
struct ImportBanner {
    text: String,
    file: PathBuf,
}

struct App {
    core: Core,
    own_hwnd: Option<isize>,
    /// The window was opened by a hotkey press just to pick an entry: close it afterwards.
    close_after_pick: bool,
    first_frame: bool,
    autostart: bool,

    // lock screen
    pw: Zeroizing<String>,
    pw2: Zeroizing<String>,
    lock_error: Option<String>,

    // main screen
    search: String,
    focus_search: bool,
    selected: Option<Uuid>,
    draft: Option<Draft>,
    show_password: bool,
    confirm_delete: bool,
    rule_exe: String,
    rule_title: String,
    link_next: bool,
    settings: Option<(Config, Zeroizing<String>, Zeroizing<String>)>,
    banner: Option<ImportBanner>,

    // auto-type
    picker: Option<Picker>,
    status: Option<(String, bool, Instant)>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, mut core: Core) -> Self {
        let own_hwnd = {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            cc.window_handle().ok().and_then(|h| match h.as_raw() {
                RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
                _ => None,
            })
        };
        core.waker.set(Some(cc.egui_ctx.clone()));
        // A hotkey press from tray mode that needs the picker or the unlock screen.
        let picker = core.pending.take().map(|target| {
            let suggested = core
                .vault
                .as_ref()
                .map(|v| matcher::find_candidates(&v.data.entries, &target.info).iter().map(|c| c.index).collect())
                .unwrap_or_default();
            Picker::new(target, suggested)
        });
        let close_after_pick = picker.is_some();
        Self {
            core,
            own_hwnd,
            close_after_pick,
            first_frame: true,
            autostart: tray::autostart_enabled(),
            pw: Zeroizing::new(String::new()),
            pw2: Zeroizing::new(String::new()),
            lock_error: None,
            search: String::new(),
            focus_search: false,
            selected: None,
            draft: None,
            show_password: false,
            confirm_delete: false,
            rule_exe: String::new(),
            rule_title: String::new(),
            link_next: false,
            settings: None,
            banner: None,
            picker,
            status: None,
        }
    }

    fn set_status(&mut self, msg: impl Into<String>, error: bool) {
        self.status = Some((msg.into(), error, Instant::now()));
    }

    fn lock(&mut self) {
        self.core.lock();
        self.draft = None;
        self.selected = None;
        self.picker = None;
        self.settings = None;
        self.link_next = false;
        self.show_password = false;
    }

    fn bring_to_front(&self, ctx: &egui::Context) {
        if let Some(h) = self.own_hwnd {
            window::focus(h);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn copy_secret(&mut self, text: String, what: &str) {
        let res = self.core.copy_secret(&text);
        drop(Zeroizing::new(text));
        let secs = self.core.cfg.clipboard_clear_secs;
        match res {
            Ok(()) if secs > 0 => self.set_status(format!("{what} copied, clipboard clears in {secs}s"), false),
            Ok(()) => self.set_status(format!("{what} copied"), false),
            Err(e) => self.set_status(format!("Couldn't copy: {e}"), true),
        }
    }

    // ---------------------------------------------------------------- auto-type

    fn on_hotkey(&mut self, ctx: &egui::Context, target: ActiveWindow) {
        if Some(target.handle) == self.own_hwnd {
            return; // pressed while ferrokey itself is focused
        }
        if self.link_next {
            self.link_next = false;
            match (suggested_rule(&target.info), self.draft.as_mut()) {
                (Some(rule), Some(d)) => {
                    if !d.rules.contains(&rule) {
                        d.rules.push(rule.clone());
                        d.dirty = true;
                    }
                    self.set_status(format!("Linked to {rule}. Press Save to keep it."), false);
                }
                _ => self.set_status("Couldn't read that window, try again", true),
            }
            self.bring_to_front(ctx);
            return;
        }
        let Some(vault) = &self.core.vault else {
            self.picker = Some(Picker::new(target, Vec::new()));
            self.set_status("Unlock to auto-type", false);
            self.bring_to_front(ctx);
            return;
        };
        let cands = matcher::find_candidates(&vault.data.entries, &target.info);
        if let Some(i) = matcher::clear_winner(&cands) {
            self.core.last_activity = Instant::now();
            self.type_entry(i, target, false);
        } else {
            let suggested = cands.iter().map(|c| c.index).collect();
            self.picker = Some(Picker::new(target, suggested));
            self.bring_to_front(ctx);
        }
    }

    fn type_entry(&mut self, idx: usize, target: ActiveWindow, refocus: bool) {
        self.core.type_entry(idx, target, refocus);
    }

    // ---------------------------------------------------------------- screens

    fn lock_screen(&mut self, ui: &mut egui::Ui) {
        let exists = self.core.vault_path.exists();
        let mut submit = false;
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.22).max(20.0));
            ui.heading(RichText::new("ferrokey").size(28.0));
            ui.add_space(4.0);
            if let Some(p) = &self.picker {
                ui.label(format!("Unlock to auto-type into \"{}\"", short(&p.target.info.title, 50)));
            } else if exists {
                ui.label("Enter your master password");
            } else {
                ui.label("Create a vault: choose a master password (10+ characters)");
            }
            ui.add_space(12.0);
            let r = ui.add(
                TextEdit::singleline(&mut *self.pw)
                    .password(true)
                    .hint_text("Master password")
                    .desired_width(260.0),
            );
            if !r.has_focus() && self.pw.is_empty() {
                r.request_focus();
            }
            submit |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if !exists {
                let r2 = ui.add(
                    TextEdit::singleline(&mut *self.pw2)
                        .password(true)
                        .hint_text("Repeat password")
                        .desired_width(260.0),
                );
                submit |= r2.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            }
            ui.add_space(8.0);
            if ui.button(if exists { "Unlock" } else { "Create vault" }).clicked() {
                submit = true;
            }
            if let Some(err) = &self.lock_error {
                ui.add_space(6.0);
                ui.colored_label(Color32::from_rgb(220, 80, 70), err);
            }
            ui.add_space(16.0);
            ui.small(RichText::new(self.core.vault_path.display().to_string()).weak());
        });

        if submit {
            let res = if exists {
                Vault::open(&self.core.vault_path, &self.pw)
            } else if self.pw.chars().count() < 10 {
                Err(anyhow::anyhow!("Use at least 10 characters"))
            } else if *self.pw != *self.pw2 {
                Err(anyhow::anyhow!("Passwords don't match"))
            } else {
                Vault::create(&self.core.vault_path, &self.pw)
            };
            match res {
                Ok(v) => {
                    self.core.vault = Some(v);
                    self.core.on_unlocked();
                    self.lock_error = None;
                    self.core.last_activity = Instant::now();
                    // Resume a hotkey press that happened while locked.
                    if let Some(p) = self.picker.take() {
                        let cands = matcher::find_candidates(&self.core.vault.as_ref().unwrap().data.entries, &p.target.info);
                        self.picker = Some(Picker::new(p.target, cands.iter().map(|c| c.index).collect()));
                    }
                }
                Err(e) => self.lock_error = Some(format!("{e:#}")),
            }
            self.pw.clear();
            self.pw2.clear();
        }
    }

    fn picker_screen(&mut self, ui: &mut egui::Ui) {
        let Some(vault) = &self.core.vault else { return };
        let Some(p) = &mut self.picker else { return };
        let entries = &vault.data.entries;

        ui.heading("Auto-type");
        ui.label(format!("Into: {}", short(&p.target.info.title, 70)));
        ui.label(RichText::new(p.target.info.exe_name()).weak());
        ui.add_space(6.0);

        let r = ui.add(TextEdit::singleline(&mut p.query).hint_text("Search entries…").desired_width(f32::INFINITY));
        if p.focus_search {
            r.request_focus();
            p.focus_search = false;
        }
        if r.changed() {
            p.highlight = 0;
        }

        let q = p.query.to_lowercase();
        let list: Vec<usize> = if q.is_empty() && !p.suggested.is_empty() {
            p.suggested.clone()
        } else {
            let mut v: Vec<usize> = (0..entries.len()).filter(|&i| entry_matches(&entries[i], &q)).collect();
            v.sort_by_key(|&i| entries[i].title.to_lowercase());
            v
        };
        if q.is_empty() {
            ui.label(if p.suggested.is_empty() {
                "No entry is linked to this window yet. Pick one:"
            } else {
                "Suggested:"
            });
        }

        let (up, down, enter, esc) = ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::Enter),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if down && p.highlight + 1 < list.len() {
            p.highlight += 1;
        }
        if up && p.highlight > 0 {
            p.highlight -= 1;
        }

        let rule = suggested_rule(&p.target.info);
        let mut chosen = None;
        let list_h = (ui.available_height() - 70.0).max(80.0);
        egui::ScrollArea::vertical().max_height(list_h).auto_shrink([false, true]).show_rows(
            ui,
            ROW_H,
            list.len(),
            |ui, range| {
                for row in range {
                    let e = &entries[list[row]];
                    let text = format!("{}   {}", e.title, e.login_name());
                    let r = ui
                        .with_layout(Layout::top_down_justified(Align::LEFT), |ui| ui.selectable_label(row == p.highlight, text))
                        .inner;
                    if row == p.highlight && (up || down) {
                        r.scroll_to_me(None);
                    }
                    if r.clicked() {
                        chosen = Some(list[row]);
                    }
                }
            },
        );
        if list.is_empty() {
            ui.label(RichText::new("Nothing found").weak());
        }

        ui.add_space(6.0);
        if let Some(rule) = &rule {
            ui.checkbox(&mut p.remember, format!("Remember for {rule}"));
        }
        let mut cancel = esc;
        ui.horizontal(|ui| {
            if ui.add_enabled(!list.is_empty(), egui::Button::new("Type  (Enter)")).clicked() {
                chosen = list.get(p.highlight).copied();
            }
            if ui.button("Cancel  (Esc)").clicked() {
                cancel = true;
            }
        });
        if enter && chosen.is_none() {
            chosen = list.get(p.highlight).copied();
        }

        if cancel {
            self.picker = None;
            if std::mem::take(&mut self.close_after_pick) {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        if let Some(i) = chosen {
            let p = self.picker.take().unwrap();
            let mut save_err = None;
            let mut did_save = false;
            if p.remember
                && let (Some(rule), Some(v)) = (rule, self.core.vault.as_mut())
                    && !v.data.entries[i].rules.contains(&rule) {
                        v.data.entries[i].rules.push(rule);
                        save_err = v.save().err();
                        did_save = true;
                        if self.draft.as_ref().is_some_and(|d| d.id == v.data.entries[i].id && !d.dirty) {
                            self.draft = Some(Draft::from_entry(&v.data.entries[i]));
                        }
                    }
            if let Some(e) = save_err {
                self.set_status(format!("Couldn't save link: {e:#}"), true);
            } else if did_save {
                self.core.saved();
            }
            self.type_entry(i, p.target, true);
            if std::mem::take(&mut self.close_after_pick) {
                // Opened just for this: close; the process waits for typing to finish.
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let r = ui.add(TextEdit::singleline(&mut self.search).hint_text("Search  (Ctrl+F)").desired_width(220.0));
            if self.focus_search {
                r.request_focus();
                self.focus_search = false;
            }
            if ui.button("+ New").on_hover_text("Ctrl+N").clicked() {
                self.new_entry();
            }
            if ui.button("Import…").on_hover_text("Import a Proton Pass export").clicked() {
                self.import_dialog();
            }
            if ui.button("Settings").clicked() {
                self.settings = match self.settings {
                    Some(_) => None,
                    None => Some((self.core.cfg.clone(), Zeroizing::default(), Zeroizing::default())),
                };
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Quit").on_hover_text("Close ferrokey completely (the X button keeps it in the tray)").clicked() {
                    self.core.quit = true;
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
                if ui.button("Lock").on_hover_text("Ctrl+L").clicked() {
                    self.lock();
                }
                match &self.core.hotkey_status {
                    Ok(s) => ui.label(RichText::new(format!("Hotkey: {s}")).weak()),
                    Err(e) => ui.colored_label(Color32::from_rgb(220, 140, 60), format!("Hotkey: {e}")),
                };
            });
        });
    }

    fn entry_list(&mut self, ui: &mut egui::Ui) {
        let Some(vault) = &self.core.vault else { return };
        let entries = &vault.data.entries;
        let q = self.search.to_lowercase();
        let mut list: Vec<usize> = (0..entries.len()).filter(|&i| entry_matches(&entries[i], &q)).collect();
        list.sort_by_key(|&i| entries[i].title.to_lowercase());

        ui.label(RichText::new(format!("{} entries", list.len())).weak());
        let mut clicked = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, ROW_H, list.len(), |ui, range| {
            for row in range {
                let e = &entries[list[row]];
                let selected = self.selected == Some(e.id);
                let mut text = e.title.clone();
                if !e.rules.is_empty() {
                    text.push_str("  (linked)");
                }
                let r = ui
                    .with_layout(Layout::top_down_justified(Align::LEFT), |ui| ui.selectable_label(selected, short(&text, 40)))
                    .inner
                    .on_hover_text(e.login_name());
                if r.clicked() {
                    clicked = Some(e.id);
                }
            }
        });
        if let Some(id) = clicked {
            self.select(id);
        }
    }

    fn select(&mut self, id: Uuid) {
        if self.draft.as_ref().is_some_and(|d| d.dirty) {
            self.save_draft(); // switching entries keeps your edits
        }
        let Some(v) = &self.core.vault else { return };
        if let Some(e) = v.data.entries.iter().find(|e| e.id == id) {
            self.draft = Some(Draft::from_entry(e));
            self.selected = Some(id);
            self.show_password = false;
            self.confirm_delete = false;
            self.link_next = false;
        }
    }

    fn new_entry(&mut self) {
        if self.draft.as_ref().is_some_and(|d| d.dirty) {
            self.save_draft();
        }
        let e = Entry::new("");
        let mut d = Draft::from_entry(&e);
        d.is_new = true;
        self.selected = Some(d.id);
        self.draft = Some(d);
        self.show_password = true;
    }

    fn save_draft(&mut self) {
        let (Some(v), Some(d)) = (self.core.vault.as_mut(), self.draft.as_mut()) else { return };
        if let Err(e) = ferrokey::sequence::parse(&d.sequence) {
            self.status = Some((format!("Auto-type sequence: {e}"), true, Instant::now()));
            return;
        }
        if d.is_new {
            let mut e = Entry::new("");
            e.id = d.id;
            d.apply_to(&mut e);
            v.data.entries.push(e);
            d.is_new = false;
        } else if let Some(e) = v.data.entries.iter_mut().find(|e| e.id == d.id) {
            d.apply_to(e);
        }
        d.dirty = false;
        let res = v.save();
        match res {
            Ok(()) => {
                self.core.saved();
                self.set_status("Saved", false)
            }
            Err(e) => self.set_status(format!("Save failed: {e:#}"), true),
        }
    }

    /// A login saved from the browser while this window is open.
    fn save_browser_login(&mut self, url: &str, username: &str, password: &str, id: Uuid) {
        let Some(v) = self.core.vault.as_mut() else { return };
        let Some(res) = ferrokey::browser::upsert_login(&mut v.data, url, username, password, id) else { return };
        let (i, verb) = match res {
            ferrokey::browser::Upsert::Added(i) => (i, "Saved new login"),
            ferrokey::browser::Upsert::Updated(i) => (i, "Updated password"),
            ferrokey::browser::Upsert::Unchanged(_) => return,
        };
        let title = v.data.entries[i].title.clone();
        let id = v.data.entries[i].id;
        let res = v.save();
        let fresh = Draft::from_entry(&v.data.entries[i]);
        match res {
            Ok(()) => {
                self.core.saved();
                if self.draft.as_ref().is_some_and(|d| d.id == id && !d.dirty) {
                    self.draft = Some(fresh);
                }
                self.set_status(format!("{verb} for {title} from the browser"), false);
            }
            Err(e) => self.set_status(format!("Save failed: {e:#}"), true),
        }
    }

    /// "Undo" was pressed in the browser right after a login was added.
    fn undo_browser_login(&mut self, id: Uuid) {
        if self.draft.as_ref().is_some_and(|d| d.id == id && d.dirty) {
            return self.set_status("Not undone: you're editing that login", true);
        }
        let Some(v) = self.core.vault.as_mut() else { return };
        if !ferrokey::browser::undo_added(&mut v.data, id) {
            return;
        }
        let res = v.save();
        if self.draft.as_ref().is_some_and(|d| d.id == id) {
            self.draft = None;
        }
        if self.selected == Some(id) {
            self.selected = None;
        }
        match res {
            Ok(()) => {
                self.core.saved();
                self.set_status("Removed the login the browser just saved", false);
            }
            Err(e) => self.set_status(format!("Save failed: {e:#}"), true),
        }
    }

    /// The phone was plugged in or changed: merge its vault into the open one.
    fn merge_phone(&mut self, file: Option<PathBuf>, unchanged: bool, last_sync: Option<i64>) {
        // Not while you're editing a login or choosing one; the background process asks again.
        let editing = self.draft.as_ref().is_some_and(|d| d.dirty && !d.is_new) || self.picker.is_some();
        let Some(v) = self.core.vault.as_mut().filter(|_| !editing) else {
            return self.core.tell(&ToAgent::PhoneBusy);
        };
        let res = file
            .map(std::fs::read)
            .transpose()
            .map_err(anyhow::Error::from)
            .and_then(|bytes| ferrokey::sync::apply(v, bytes.as_deref(), unchanged, last_sync))
            .map_err(|e| format!("{e:#}"));
        if let Some(d) = self.draft.as_ref().filter(|d| !d.is_new) {
            let fresh = v.data.entries.iter().find(|e| e.id == d.id).map(Draft::from_entry);
            if fresh.is_none() {
                self.selected = None; // deleted on the phone
            }
            self.draft = fresh;
        }
        if res.as_ref().is_ok_and(|(_, r)| r.from_phone > 0) {
            self.core.saved();
        }
        self.core.tell(&ToAgent::PhoneMerged(res));
    }

    fn delete_selected(&mut self) {
        let (Some(v), Some(d)) = (self.core.vault.as_mut(), self.draft.as_ref()) else { return };
        let id = d.id;
        v.data.remove(id);
        let res = v.save();
        self.draft = None;
        self.selected = None;
        match res {
            Ok(()) => {
                self.core.saved();
                self.set_status("Deleted", false)
            }
            Err(e) => self.set_status(format!("Save failed: {e:#}"), true),
        }
    }

    fn editor(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(d) = self.draft.as_mut() else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("Select an entry, or press + New").weak());
            });
            return;
        };
        let mut changed = false;
        let mut copy: Option<(String, &str)> = None;
        let mut save = false;
        let mut revert = false;
        let mut delete = false;
        let mut start_link = false;

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let w = (ui.available_width() - 90.0).clamp(220.0, 560.0);
            egui::Grid::new("editor").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                let line = |ui: &mut egui::Ui, label: &str, s: &mut String| {
                    ui.label(label);
                    let c = ui.add(TextEdit::singleline(s).desired_width(w)).changed();
                    ui.end_row();
                    c
                };
                changed |= line(ui, "Title", &mut d.title);
                changed |= line(ui, "Username", &mut d.username);
                changed |= line(ui, "Email", &mut d.email);

                ui.label("Password");
                ui.horizontal(|ui| {
                    changed |= ui
                        .add(TextEdit::singleline(&mut *d.password).password(!self.show_password).desired_width(w - 140.0))
                        .changed();
                    if ui.small_button(if self.show_password { "Hide" } else { "Show" }).clicked() {
                        self.show_password = !self.show_password;
                    }
                    if ui.small_button("Copy").clicked() {
                        copy = Some((d.password.to_string(), "Password"));
                    }
                    if ui.small_button("New").on_hover_text("Generate a new 24-character password").clicked()
                        && let Ok(p) = generate_password(24, true) {
                            *d.password = p;
                            self.show_password = true;
                            changed = true;
                        }
                });
                ui.end_row();

                ui.label("TOTP");
                ui.horizontal(|ui| {
                    changed |= ui
                        .add(
                            TextEdit::singleline(&mut *d.totp)
                                .password(true)
                                .hint_text("otpauth:// or secret")
                                .desired_width(w - 170.0),
                        )
                        .changed();
                    if !d.totp.trim().is_empty() {
                        match autotype::totp_code(&d.totp) {
                            Ok(code) => {
                                let left = 30 - (now_secs() % 30);
                                ui.monospace(format!("{} {}", &code[..code.len() / 2], &code[code.len() / 2..]));
                                ui.label(RichText::new(format!("{left}s")).weak());
                                if ui.small_button("Copy").clicked() {
                                    copy = Some((code, "Code"));
                                }
                                ctx.request_repaint_after(Duration::from_secs(1));
                            }
                            Err(_) => {
                                ui.colored_label(Color32::from_rgb(220, 80, 70), "invalid");
                            }
                        }
                    }
                });
                ui.end_row();

                ui.label("URLs");
                changed |= ui
                    .add(TextEdit::multiline(&mut d.urls).desired_rows(2).desired_width(w).hint_text("one per line"))
                    .changed();
                ui.end_row();
                changed |= line(ui, "Group", &mut d.group);
                ui.label("Notes");
                changed |= ui.add(TextEdit::multiline(&mut *d.notes).desired_rows(3).desired_width(w)).changed();
                ui.end_row();
            });

            ui.add_space(8.0);
            ui.separator();
            ui.label(RichText::new("Auto-type").strong());
            ui.horizontal(|ui| {
                ui.label("Sequence");
                changed |= ui
                    .add(TextEdit::singleline(&mut d.sequence).hint_text(DEFAULT_SEQUENCE).desired_width(f32::INFINITY))
                    .changed();
            });
            ui.label(RichText::new("Linked programs (types instantly when one of these is focused):").weak());
            let mut remove = None;
            for (i, r) in d.rules.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui.small_button("x").on_hover_text("Remove").clicked() {
                        remove = Some(i);
                    }
                    ui.label(r.to_string());
                });
            }
            if let Some(i) = remove {
                d.rules.remove(i);
                changed = true;
            }
            if d.rules.is_empty() {
                ui.label(RichText::new("None yet. Browser tabs still match by URL.").weak().italics());
            }
            ui.horizontal(|ui| {
                ui.add(TextEdit::singleline(&mut self.rule_exe).hint_text("Program.exe").desired_width(130.0));
                ui.add(TextEdit::singleline(&mut self.rule_title).hint_text("title contains (optional)").desired_width(170.0));
                let can_add = !self.rule_exe.trim().is_empty() || !self.rule_title.trim().is_empty();
                if ui.add_enabled(can_add, egui::Button::new("Add")).clicked() {
                    let opt = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
                    d.rules.push(MatchRule { exe: opt(&self.rule_exe), title: opt(&self.rule_title) });
                    self.rule_exe.clear();
                    self.rule_title.clear();
                    changed = true;
                }
                if ui
                    .button(if self.link_next { "Waiting for hotkey…" } else { "Link a program…" })
                    .on_hover_text("Click, then focus the program and press the hotkey")
                    .clicked()
                {
                    start_link = true;
                }
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(d.dirty || d.is_new, egui::Button::new("Save")).on_hover_text("Ctrl+S").clicked() {
                    save = true;
                }
                if ui.add_enabled(d.dirty && !d.is_new, egui::Button::new("Revert")).clicked() {
                    revert = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.confirm_delete {
                        if ui.button(RichText::new("Yes, delete").color(Color32::from_rgb(220, 80, 70))).clicked() {
                            delete = true;
                        }
                        if ui.button("Keep").clicked() {
                            self.confirm_delete = false;
                        }
                        ui.label("Delete this entry?");
                    } else if ui.button("Delete").clicked() {
                        if d.is_new {
                            revert = true;
                        } else {
                            self.confirm_delete = true;
                        }
                    }
                });
            });
        });

        if changed {
            d.dirty = true;
        }
        if start_link {
            self.link_next = !self.link_next;
            if self.link_next {
                let hk = pretty_hotkey(&self.core.cfg.hotkey);
                self.set_status(format!("Now focus the program and press {hk}"), false);
            }
        }
        if let Some((text, what)) = copy {
            self.copy_secret(text, what);
        }
        if save {
            self.save_draft();
        }
        if revert {
            let is_new = self.draft.as_ref().is_some_and(|d| d.is_new);
            let id = self.selected;
            self.draft = None;
            self.selected = None;
            if let (false, Some(id)) = (is_new, id) {
                self.select(id);
            }
        }
        if delete {
            self.delete_selected();
        }
    }

    fn settings_panel(&mut self, ui: &mut egui::Ui) {
        let Some((cfg, new_pw, new_pw2)) = &mut self.settings else { return };
        let mut close = false;
        let mut apply = false;
        let mut change_pw = false;
        let mut autostart_changed = false;
        let mut forget_browsers = false;
        let mut sync_now = false;
        ui.heading("Settings");
        ui.add_space(4.0);
        egui::Grid::new("settings").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
            ui.label("Auto-type hotkey");
            ui.add(TextEdit::singleline(&mut cfg.hotkey).desired_width(160.0))
                .on_hover_text("e.g. ctrl+alt+a, ctrl+shift+f9. Applies after restarting ferrokey.");
            ui.end_row();
            ui.label("Lock after idle");
            ui.add(egui::DragValue::new(&mut cfg.lock_minutes).range(1..=240).suffix(" min"));
            ui.end_row();
            ui.label("Clear copied secrets after");
            ui.add(egui::DragValue::new(&mut cfg.clipboard_clear_secs).range(0..=600).suffix(" s"));
            ui.end_row();
            ui.label("Start with Windows");
            if ui
                .checkbox(&mut self.autostart, "open in the tray when I sign in")
                .changed()
            {
                autostart_changed = true;
            }
            ui.end_row();
            ui.label("Browser extension");
            let n = Config::load().browser_tokens.len();
            if ui
                .add_enabled(n > 0, egui::Button::new(format!("Forget paired browsers ({n})")))
                .on_hover_text("Browsers will have to click Connect again")
                .clicked()
            {
                forget_browsers = true;
            }
            ui.end_row();
            ui.label("Phone");
            ui.horizontal(|ui| {
                ui.checkbox(&mut cfg.phone_sync, "sync when plugged in")
                    .on_hover_text("Needs the Ferrokey app and USB debugging on the phone. Press Save settings after changing this.");
                if ui.button("Sync now").clicked() {
                    sync_now = true;
                }
            });
            ui.end_row();
            ui.label("");
            if self.core.phone.error {
                ui.colored_label(Color32::from_rgb(220, 140, 60), &self.core.phone.text);
            } else {
                ui.label(RichText::new(&self.core.phone.text).weak());
            }
            ui.end_row();
            ui.label("Vault file");
            ui.label(RichText::new(self.core.vault_path.display().to_string()).weak());
            ui.end_row();
        });
        ui.horizontal(|ui| {
            if ui.button("Save settings").clicked() {
                apply = true;
            }
            if ui.button("Close").clicked() {
                close = true;
            }
        });

        ui.add_space(12.0);
        ui.separator();
        ui.label(RichText::new("Change master password").strong());
        ui.add(TextEdit::singleline(&mut **new_pw).password(true).hint_text("New password").desired_width(220.0));
        ui.add(TextEdit::singleline(&mut **new_pw2).password(true).hint_text("Repeat").desired_width(220.0));
        if ui.button("Change password").clicked() {
            change_pw = true;
        }

        let cfg_snapshot = apply.then(|| cfg.clone());
        let pw_pair = change_pw.then(|| (Zeroizing::new(new_pw.to_string()), Zeroizing::new(new_pw2.to_string())));
        if let Some(new_cfg) = cfg_snapshot {
            if let Err(e) = parse_hotkey(&new_cfg.hotkey) {
                self.set_status(format!("{e}"), true);
                return;
            }
            let hotkey_changed = new_cfg.hotkey != self.core.cfg.hotkey;
            // Start from the file on disk so things saved elsewhere (browser pairings) are kept.
            let mut merged = Config::load();
            merged.hotkey = new_cfg.hotkey;
            merged.lock_minutes = new_cfg.lock_minutes;
            merged.clipboard_clear_secs = new_cfg.clipboard_clear_secs;
            merged.phone_sync = new_cfg.phone_sync;
            self.core.cfg = merged;
            let res = self.core.cfg.save();
            if res.is_ok() {
                self.core.config_changed();
            }
            match res {
                Ok(()) if hotkey_changed => self.set_status("Saved. Restart ferrokey to use the new hotkey.", false),
                Ok(()) => self.set_status("Settings saved", false),
                Err(e) => self.set_status(format!("Couldn't save settings: {e:#}"), true),
            }
        }
        if let Some((a, b)) = pw_pair {
            let res = if a.chars().count() < 10 {
                Err(anyhow::anyhow!("Use at least 10 characters"))
            } else if *a != *b {
                Err(anyhow::anyhow!("Passwords don't match"))
            } else if let Some(v) = self.core.vault.as_mut() {
                v.change_password(&a)
            } else {
                Ok(())
            };
            match res {
                Ok(()) => {
                    self.core.on_unlocked(); // new key for the tray
                    if let Some((_, p1, p2)) = &mut self.settings {
                        p1.clear();
                        p2.clear();
                    }
                    self.set_status("Master password changed", false);
                }
                Err(e) => self.set_status(format!("{e:#}"), true),
            }
        }
        if sync_now {
            self.core.tell(&ToAgent::SyncPhone);
        }
        if forget_browsers {
            let mut c = Config::load();
            c.browser_tokens.clear();
            match c.save() {
                Ok(()) => {
                    self.core.cfg.browser_tokens.clear();
                    self.core.config_changed();
                    self.set_status("Paired browsers forgotten", false);
                }
                Err(e) => self.set_status(format!("Couldn't save settings: {e:#}"), true),
            }
        }
        if autostart_changed {
            match tray::set_autostart(self.autostart) {
                Ok(()) if self.autostart => self.set_status("ferrokey will start in the tray when you sign in", false),
                Ok(()) => self.set_status("Won't start with Windows", false),
                Err(e) => {
                    self.autostart = !self.autostart;
                    self.set_status(format!("Couldn't change startup setting: {e:#}"), true);
                }
            }
        }
        if close {
            self.settings = None;
        }
    }

    fn import_dialog(&mut self) {
        #[cfg(windows)]
        let file = rfd::FileDialog::new()
            .set_title("Choose your Proton Pass export")
            .add_filter("Proton Pass export", &["zip", "json", "csv"])
            .pick_file();
        #[cfg(not(windows))]
        let file: Option<PathBuf> = {
            self.set_status("Use `ferrokey import protonpass <file>` on this platform", true);
            None
        };
        let Some(file) = file else { return };
        let Some(v) = self.core.vault.as_mut() else { return };
        match import::protonpass::import_file(&file, false) {
            Ok(rep) => {
                let found = rep.entries.len();
                let stats = import::merge(&mut v.data, rep.entries);
                if let Err(e) = v.save() {
                    self.set_status(format!("Save failed: {e:#}"), true);
                    return;
                }
                self.core.saved();
                let mut text = format!("Imported {found} logins: {} new, {} updated.", stats.added, stats.updated);
                if rep.skipped_trashed > 0 {
                    text.push_str(&format!(" Skipped {} in trash.", rep.skipped_trashed));
                }
                let other: usize = rep.skipped_other.iter().map(|(_, n)| n).sum();
                if other > 0 {
                    text.push_str(&format!(" Skipped {other} non-login items."));
                }
                self.banner = Some(ImportBanner { text, file });
            }
            Err(e) => self.set_status(format!("Import failed: {e:#}"), true),
        }
    }

    fn import_banner(&mut self, ui: &mut egui::Ui) {
        let Some(b) = &self.banner else { return };
        let mut dismiss = false;
        let mut delete = false;
        egui::Frame::group(ui.style()).fill(ui.visuals().faint_bg_color).show(ui, |ui| {
            ui.label(&b.text);
            ui.label(
                RichText::new("The export file has all your passwords in plain text. Delete it now.")
                    .color(Color32::from_rgb(220, 140, 60)),
            );
            ui.horizontal(|ui| {
                if ui.button("Delete export file").clicked() {
                    delete = true;
                }
                if ui.button("I'll do it myself").clicked() {
                    dismiss = true;
                }
            });
        });
        if delete {
            let path = b.file.clone();
            match std::fs::remove_file(&path) {
                Ok(()) => self.set_status(format!("Deleted {}", path.display()), false),
                Err(e) => self.set_status(format!("Couldn't delete it: {e}"), true),
            }
            self.banner = None;
        } else if dismiss {
            self.banner = None;
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| match &self.status {
            Some((msg, err, at)) if at.elapsed() < Duration::from_secs(8) => {
                if *err {
                    ui.colored_label(Color32::from_rgb(220, 80, 70), msg);
                } else {
                    ui.label(msg);
                }
            }
            _ => {
                ui.label(
                    RichText::new(format!(
                        "Press {} in a login field to auto-type{}",
                        pretty_hotkey(&self.core.cfg.hotkey),
                        if self.core.has_tray { ". Closing this window keeps ferrokey in the tray." } else { "" }
                    ))
                    .weak(),
                );
            }
        });
    }
}

impl Picker {
    fn new(target: ActiveWindow, suggested: Vec<usize>) -> Self {
        Self { target, query: String::new(), suggested, highlight: 0, remember: true, focus_search: true }
    }
}

impl eframe::App for App {
    /// Runs even while the window is minimized, so the hotkey always works.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.first_frame {
            self.first_frame = false;
            if self.picker.is_some() {
                self.bring_to_front(ctx);
            }
        }
        while let Ok(ev) = self.core.events.try_recv() {
            match ev {
                AppEvent::Hotkey(target) => self.on_hotkey(ctx, target),
                AppEvent::Open => self.bring_to_front(ctx),
                AppEvent::Lock => self.lock(),
                AppEvent::Quit => {
                    self.core.quit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                AppEvent::SaveLogin { url, username, password, id } => {
                    self.save_browser_login(&url, &username, &password, id)
                }
                AppEvent::UndoLogin { id } => self.undo_browser_login(id),
                AppEvent::Activity => self.core.last_activity = Instant::now(),
                AppEvent::MergePhone { file, unchanged, last_sync } => self.merge_phone(file, unchanged, last_sync),
                AppEvent::Phone { status, show } => {
                    if show {
                        self.set_status(status.text.clone(), status.error);
                    }
                    self.core.phone = status;
                }
            }
        }
        while let Ok(msg) = self.core.status_rx.try_recv() {
            match msg.strip_prefix('!') {
                Some(err) => self.set_status(err.to_string(), true),
                None => self.set_status(msg, false),
            }
        }
        self.core.tick();
        if self.core.vault.is_none() && (self.draft.is_some() || self.settings.is_some()) {
            self.lock(); // auto-locked: drop decrypted data shown in the UI too
        }
        // Wake up only when there is something to do (auto-lock, clipboard wipe).
        ctx.request_repaint_after(self.core.next_tick_in());
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.core.finish_typing();
        if self.core.quit {
            self.core.tell_quit();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| !i.events.is_empty()) {
            self.core.last_activity = Instant::now();
        }

        if self.core.vault.is_none() {
            egui::CentralPanel::default().show(ui, |ui| self.lock_screen(ui));
            return;
        }

        // Keyboard shortcuts
        let (ctrl_f, ctrl_n, ctrl_s, ctrl_l, ctrl_w) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::COMMAND, Key::F),
                i.consume_key(Modifiers::COMMAND, Key::N),
                i.consume_key(Modifiers::COMMAND, Key::S),
                i.consume_key(Modifiers::COMMAND, Key::L),
                i.consume_key(Modifiers::COMMAND, Key::W),
            )
        });
        if ctrl_w {
            // Close the window; with a tray icon ferrokey keeps running in the background.
            if self.draft.as_ref().is_some_and(|d| d.dirty) {
                self.save_draft();
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if ctrl_l {
            self.lock();
            return;
        }

        if self.picker.is_some() {
            egui::CentralPanel::default().show(ui, |ui| self.picker_screen(ui));
            return;
        }
        if ctrl_f {
            self.focus_search = true;
        }
        if ctrl_n {
            self.new_entry();
        }
        if ctrl_s {
            self.save_draft();
        }

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui);
            ui.add_space(2.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("list").resizable(true).default_size(240.0).min_size(170.0).show(ui, |ui| {
            ui.add_space(4.0);
            self.entry_list(ui);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            self.import_banner(ui);
            if self.settings.is_some() {
                self.settings_panel(ui);
            } else {
                self.editor(ui, &ctx);
            }
        });
    }
}

fn entry_matches(e: &Entry, q: &str) -> bool {
    q.is_empty()
        || e.title.to_lowercase().contains(q)
        || e.login_name().to_lowercase().contains(q)
        || e.group.to_lowercase().contains(q)
        || e.urls.iter().any(|u| u.to_lowercase().contains(q))
}

fn short(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max - 1).collect::<String>())
    }
}

#[cfg(test)]
mod icon_tests {
    #[test]
    fn built_in_icons_load() {
        assert_eq!(super::app_icon().width, 256);
        assert_eq!(super::tray_icon().width, 32);
    }
}
