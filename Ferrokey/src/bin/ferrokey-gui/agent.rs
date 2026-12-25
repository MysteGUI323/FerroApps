//! The background process: tray icon, global hotkey, unlocked vault, clipboard
//! wiping and auto-lock. It never creates a window or loads graphics, which keeps
//! it at a few MB. The window is a separate process started on demand.

use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

use ferrokey::adb::Device;
use ferrokey::autotype;
use ferrokey::browser;
use ferrokey::config::Config;
use ferrokey::daemon::{self, parse_hotkey};
use ferrokey::matcher;
use ferrokey::sync;
use ferrokey::vault::Vault;
use ferrokey::window::ActiveWindow;

use crate::ipc::{self, PhoneStatus, Target, ToAgent, ToWindow};
use crate::phone;
use crate::tray;

pub enum Event {
    Hotkey(ActiveWindow),
    Open,
    Lock,
    Quit,
    FromWindow(ToAgent),
    WindowClosed,
    /// A request from the browser extension (via ferrokey-host).
    Browser { req: Value, reply: Sender<Value> },
    PairDecision { approved: bool, id: Value, reply: Sender<Value> },
    /// Phones that are plugged in right now.
    Phones(Vec<Device>),
    PhonePulled(Result<sync::Pulled, String>),
    PhonePushed { res: Result<bool, String>, rep: sync::Report },
}

/// How often to look for edits made on the phone while it stays plugged in.
const PHONE_CHECK: Duration = Duration::from_secs(20);

/// How long a login added from the browser can be undone there.
const UNDO_FOR: Duration = Duration::from_secs(600);

struct PhoneSync {
    tracker: phone::Tracker,
    started: bool,
    devices: Vec<Device>,
    /// Which phone is next, when several are plugged in.
    turn: usize,
    /// A sync is running.
    busy: bool,
    due: Instant,
    /// "Sync now" was pressed: report back even when nothing changed.
    asked: bool,
    /// Waiting for the window to merge this.
    job: Option<sync::Job>,
    status: PhoneStatus,
}

struct WindowProc {
    child: Child,
    stdin: ChildStdin,
}

pub struct Agent {
    cfg: Config,
    vault_path: PathBuf,
    key: Option<Zeroizing<[u8; 32]>>,
    vault: Option<Vault>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    hotkey_status: Result<String, String>,
    last_activity: Instant,
    clip: Option<(Instant, Zeroizing<String>)>,
    window: Option<WindowProc>,
    quitting: bool,
    pairing: bool,
    activity_sent: Instant,
    /// Logins the browser just added: the only ones it may remove again.
    added: Vec<(Uuid, Instant)>,
    phone: PhoneSync,
}

impl Agent {
    pub fn new() -> Self {
        let cfg = Config::load();
        let vault_path = cfg.vault_path().unwrap_or_else(|_| PathBuf::from("vault.fkv"));
        let (tx, rx) = channel();
        let htx = tx.clone();
        let hotkey_status = parse_hotkey(&cfg.hotkey)
            .and_then(|hk| {
                ferrokey::hotkey::spawn(hk, move |target| {
                    let _ = htx.send(Event::Hotkey(target));
                })
            })
            .map(|_| format!("{} ready", pretty_hotkey(&cfg.hotkey)))
            .map_err(|e| format!("{}: {e}", pretty_hotkey(&cfg.hotkey)));
        Self {
            cfg,
            vault_path,
            key: None,
            vault: None,
            tx,
            rx,
            hotkey_status,
            last_activity: Instant::now(),
            clip: None,
            window: None,
            quitting: false,
            pairing: false,
            activity_sent: Instant::now(),
            added: Vec::new(),
            phone: PhoneSync {
                tracker: phone::Tracker::default(),
                started: false,
                devices: Vec::new(),
                turn: 0,
                busy: false,
                due: Instant::now(),
                asked: false,
                job: None,
                status: PhoneStatus { text: "Plug in your phone to sync it".into(), error: false },
            },
        }
    }

    pub fn sender(&self) -> Sender<Event> {
        self.tx.clone()
    }

    pub fn run(mut self, start_hidden: bool) {
        let icon = crate::tray_icon();
        let mut tray = tray::Tray::new(self.tx.clone(), icon.rgba, icon.width).ok();
        let has_tray = tray.is_some();
        self.start_browser_bridge();
        if !start_hidden || !has_tray {
            self.open_window(None, has_tray);
        }

        loop {
            if let Some(t) = tray.as_mut() {
                t.pump();
            }
            if let Ok(ev) = self.rx.recv_timeout(Duration::from_millis(50)) {
                match ev {
                    Event::Hotkey(target) => self.on_hotkey(target, has_tray),
                    Event::Open => {
                        if self.window.is_some() {
                            self.send_to_window(&ToWindow::Open);
                        } else {
                            self.open_window(None, has_tray);
                        }
                    }
                    Event::Lock => {
                        self.lock();
                        self.send_to_window(&ToWindow::Lock);
                    }
                    Event::Quit => {
                        self.quitting = true;
                        if self.window.is_some() {
                            self.send_to_window(&ToWindow::Quit);
                        } else {
                            break;
                        }
                    }
                    Event::FromWindow(msg) => self.handle_window_msg(msg),
                    Event::Browser { req, reply } => self.handle_browser(req, reply, has_tray),
                    Event::PairDecision { approved, id, reply } => self.finish_pairing(approved, id, reply),
                    Event::Phones(d) => self.on_phones(d),
                    Event::PhonePulled(res) => self.on_phone_pulled(res),
                    Event::PhonePushed { res, rep } => self.on_phone_pushed(res, rep),
                    Event::WindowClosed => {
                        if self.phone.job.take().is_some() {
                            self.phone_done(); // it closed before answering; try again later
                        }
                        if let Some(mut w) = self.window.take() {
                            let _ = w.child.wait();
                        }
                        if self.quitting || !has_tray {
                            break;
                        }
                        // Reload so background auto-type sees edits made in the window.
                        self.reload_vault();
                        self.cfg = Config::load();
                        self.last_activity = Instant::now();
                    }
                }
            }
            self.tick();
            if let Some(t) = tray.as_mut() {
                t.update(self.key.is_some());
            }
        }
        self.phone.tracker.stop();
        self.lock();
    }

    fn reload_vault(&mut self) {
        if let Some(k) = &self.key {
            match Vault::open_with_key(&self.vault_path, k.clone()) {
                Ok(v) => self.vault = Some(v),
                Err(_) => self.lock(),
            }
        }
    }

    // ------------------------------------------------------------ phone sync

    /// Runs on every tick: starts a sync when one is due and possible.
    fn phone_tick(&mut self) {
        if !(self.cfg.phone_sync || self.phone.asked) || self.vault.is_none() {
            return;
        }
        if !self.phone.started {
            self.phone.started = true;
            self.phone.tracker.start(self.tx.clone());
            self.phone.due = Instant::now() + Duration::from_secs(4); // adb may need to start
            return;
        }
        if self.phone.busy || Instant::now() < self.phone.due {
            return;
        }
        let ready: Vec<&Device> = self.phone.devices.iter().filter(|d| d.ready).collect();
        if ready.is_empty() {
            if self.phone.asked {
                self.phone_status("No phone found. Plug it in and turn on USB debugging", true);
            }
            return;
        }
        let serial = ready[self.phone.turn % ready.len()].serial.clone();
        self.phone.turn = self.phone.turn.wrapping_add(1);
        self.phone.busy = true;
        phone::pull(serial, self.vault_path.clone(), self.tx.clone());
    }

    fn on_phones(&mut self, devices: Vec<Device>) {
        if devices.iter().any(|d| !d.ready) {
            self.phone_status("Allow USB debugging for this PC on your phone", true);
        } else if devices.is_empty() && !self.phone.devices.is_empty() && !self.phone.status.error {
            self.phone.status.text.push_str(" (unplugged)");
            let msg = ToWindow::Phone { status: self.phone.status.clone(), show: false };
            self.send_to_window(&msg);
        }
        self.phone.devices = devices;
        self.phone_soon();
    }

    /// Something changed here: sync in a moment instead of at the next check.
    fn phone_soon(&mut self) {
        self.phone.due = Instant::now() + Duration::from_secs(1);
    }

    fn phone_done(&mut self) {
        self.phone.busy = false;
        self.phone.due = Instant::now() + PHONE_CHECK;
        let _ = std::fs::remove_file(self.phone_file());
    }

    /// Where the phone's (encrypted) vault waits for the window to merge it.
    fn phone_file(&self) -> PathBuf {
        self.vault_path.with_extension("phone")
    }

    /// The same error every 20 seconds isn't news; a successful sync with changes is.
    fn phone_status(&mut self, text: &str, error: bool) {
        let status = PhoneStatus { text: text.into(), error };
        let show = std::mem::take(&mut self.phone.asked) || (error && status != self.phone.status);
        self.phone.status = status.clone();
        self.send_to_window(&ToWindow::Phone { status, show });
    }

    fn on_phone_pulled(&mut self, res: Result<sync::Pulled, String>) {
        let job = match res {
            Ok(sync::Pulled::Ready(job)) => job,
            Ok(p) => {
                // A phone without the app isn't worth a message unless asked.
                if let Some((text, error)) = phone::explain(&p)
                    && (self.phone.asked || !matches!(p, sync::Pulled::NoApp))
                {
                    self.phone_status(text, error);
                }
                return self.phone_done();
            }
            Err(e) => {
                self.phone_status(&format!("Phone sync: {e}"), true);
                return self.phone_done();
            }
        };
        if self.vault.is_none() {
            return self.phone_done(); // locked meanwhile
        }
        if self.window.is_some() {
            // The window has the vault open: let it merge, so nothing gets overwritten.
            let file = self.phone_file();
            if let Some(bytes) = &job.file
                && let Err(e) = std::fs::write(&file, bytes)
            {
                self.phone_status(&format!("Phone sync: {e}"), true);
                return self.phone_done();
            }
            let msg = ToWindow::MergePhone {
                file: job.file.is_some().then_some(file),
                unchanged: job.unchanged,
                last_sync: job.last_sync,
            };
            self.phone.job = Some(job);
            self.send_to_window(&msg);
            return;
        }
        self.reload_vault(); // pick up changes made with the command line
        let Some(v) = self.vault.as_mut() else { return self.phone_done() };
        let res = sync::apply(v, job.file.as_deref(), job.unchanged, job.last_sync).map_err(|e| format!("{e:#}"));
        self.on_phone_merged(job, res);
    }

    fn on_phone_merged(&mut self, job: sync::Job, res: Result<(bool, sync::Report), String>) {
        match res {
            Ok((needed, rep)) => phone::push(job, self.vault_path.clone(), needed, rep, self.tx.clone()),
            Err(e) => {
                self.phone_status(&format!("Phone sync: {e}"), true);
                self.phone_done();
            }
        }
    }

    fn on_phone_pushed(&mut self, res: Result<bool, String>, rep: sync::Report) {
        self.phone_done();
        match res {
            Ok(true) => {
                self.phone.asked |= rep != sync::Report::default();
                self.phone_status(&sync::describe(&rep), false);
            }
            Ok(false) => self.phone_soon(), // edited on the phone this very moment: go again
            Err(e) => self.phone_status(&format!("Phone sync: {e}"), true),
        }
    }

    // ------------------------------------------------------------ browser extension

    fn start_browser_bridge(&mut self) {
        let _ = ferrokey::bridge::register();
        let tx = self.tx.clone();
        let _ = ferrokey::bridge::listen(move |conn| {
            let tx = tx.clone();
            std::thread::spawn(move || serve_browser(conn, tx));
        });
    }

    /// Browser use keeps ferrokey unlocked, in the window too.
    fn browser_activity(&mut self) {
        self.last_activity = Instant::now();
        if self.window.is_some() && self.activity_sent.elapsed() > Duration::from_secs(20) {
            self.activity_sent = Instant::now();
            self.send_to_window(&ToWindow::Activity);
        }
    }

    fn token_ok(&self, req: &Value) -> bool {
        let Some(t) = req.get("token").and_then(Value::as_str) else { return false };
        let h = token_hash(t);
        self.cfg.browser_tokens.contains(&h)
    }

    fn handle_browser(&mut self, req: Value, reply: Sender<Value>, has_tray: bool) {
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let send = |mut v: Value| {
            v["id"] = id.clone();
            let _ = reply.send(v);
        };
        let expected = format!("chrome-extension://{}/", ferrokey::bridge::EXTENSION_ID);
        if req.get("origin").and_then(Value::as_str) != Some(expected.as_str()) {
            return send(json!({"error": "unknown_extension"}));
        }
        let kind = req.get("type").and_then(Value::as_str).unwrap_or("");
        let s = |k: &str| req.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let paired = self.token_ok(&req);

        match kind {
            "hello" => send(json!({"paired": paired, "locked": self.vault.is_none(), "undo": true})),
            "pair" => {
                if paired {
                    return send(json!({"paired": true}));
                }
                if self.pairing {
                    return send(json!({"error": "pairing_busy"}));
                }
                // Show the code the extension displays, so you can check they match.
                let code: String = s("code").chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
                self.pairing = true;
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    let approved = tray::confirm_pairing(&code);
                    let _ = tx.send(Event::PairDecision { approved, id, reply });
                });
            }
            _ if !paired => send(json!({"error": "not_paired"})),
            "lock" => {
                self.lock();
                self.send_to_window(&ToWindow::Lock);
                send(json!({"locked": true}));
            }
            "unlock" => {
                if self.vault.is_some() {
                    return send(json!({"locked": false}));
                }
                if self.window.is_some() {
                    self.send_to_window(&ToWindow::Open);
                } else {
                    self.open_window(None, has_tray);
                }
                send(json!({"locked": true, "opening": true}));
            }
            _ if self.vault.is_none() => send(json!({"error": "locked"})),
            "logins" | "search" => {
                self.browser_activity();
                let v = self.vault.as_ref().unwrap();
                let idx: Vec<usize> = if kind == "logins" {
                    browser::find_for_url(&v.data.entries, &s("url"))
                } else {
                    let q = s("q").to_lowercase();
                    let mut all: Vec<usize> = (0..v.data.entries.len())
                        .filter(|&i| {
                            let e = &v.data.entries[i];
                            q.is_empty()
                                || e.title.to_lowercase().contains(&q)
                                || e.login_name().to_lowercase().contains(&q)
                                || e.group.to_lowercase().contains(&q)
                                || e.urls.iter().any(|u| u.to_lowercase().contains(&q))
                        })
                        .collect();
                    all.sort_by_key(|&i| v.data.entries[i].title.to_lowercase());
                    all
                };
                // Only names, never passwords, in lists.
                let items: Vec<Value> = idx
                    .iter()
                    .take(50)
                    .map(|&i| {
                        let e = &v.data.entries[i];
                        json!({
                            "id": e.id.to_string(),
                            "title": e.title,
                            "username": e.login_name(),
                            "url": e.urls.first().cloned().unwrap_or_default(),
                            "has_totp": !e.totp.trim().is_empty(),
                        })
                    })
                    .collect();
                send(json!({"items": items}));
            }
            "fill" | "secret" => {
                self.browser_activity();
                let v = self.vault.as_ref().unwrap();
                let Some(e) = v.data.entries.iter().find(|e| e.id.to_string() == s("entry")) else {
                    return send(json!({"error": "not_found"}));
                };
                if kind == "fill" {
                    // Filling into a page needs the page to belong to the entry,
                    // unless you picked the entry yourself in the toolbar popup.
                    let picked = req.get("picked").and_then(Value::as_bool).unwrap_or(false);
                    if !picked && browser::url_score(e, &s("url")) == 0 {
                        return send(json!({"error": "no_match"}));
                    }
                    let totp = if e.totp.trim().is_empty() { None } else { autotype::totp_code(&e.totp).ok() };
                    return send(json!({"username": e.login_name(), "password": e.password, "totp": totp}));
                }
                let value = match s("field").as_str() {
                    "username" => e.login_name().to_string(),
                    "password" => e.password.clone(),
                    "totp" => match autotype::totp_code(&e.totp) {
                        Ok(c) => c,
                        Err(err) => return send(json!({"error": err.to_string()})),
                    },
                    _ => return send(json!({"error": "bad_field"})),
                };
                // The popup copies it; wipe the clipboard later like the app does.
                let secs = self.cfg.clipboard_clear_secs;
                if secs > 0 && s("field") != "username" {
                    self.clip = Some((Instant::now() + Duration::from_secs(secs), Zeroizing::new(value.clone())));
                }
                send(json!({"value": value, "clear_secs": secs}));
            }
            "check" => {
                let v = self.vault.as_ref().unwrap();
                let state = match browser::login_state(&v.data, &s("url"), &s("username"), &s("password")) {
                    browser::LoginState::New => json!({"state": "new"}),
                    browser::LoginState::Changed(i) => json!({"state": "changed", "title": v.data.entries[i].title}),
                    browser::LoginState::Same(_) => json!({"state": "same"}),
                };
                send(state);
            }
            "save" => {
                self.browser_activity();
                let (url, user, pw) = (s("url"), s("username"), Zeroizing::new(s("password")));
                if pw.is_empty() || browser::page_host(&url).is_none() {
                    return send(json!({"error": "bad_login"}));
                }
                let v = self.vault.as_ref().unwrap();
                let is_new = browser::login_state(&v.data, &url, &user, &pw) == browser::LoginState::New;
                // Automatic saves may add a login, never change one.
                if !is_new && req.get("only_new").and_then(Value::as_bool).unwrap_or(false) {
                    return send(json!({"result": "exists"}));
                }
                let new_id = Uuid::new_v4();
                let entry = is_new.then(|| new_id.to_string());
                if is_new {
                    self.added.retain(|(_, at)| at.elapsed() < UNDO_FOR);
                    self.added.push((new_id, Instant::now()));
                }
                if self.window.is_some() {
                    // The window has the vault open: let it save, so nothing gets overwritten.
                    let msg = ToWindow::SaveLogin { url, username: user, password: pw.to_string(), id: new_id };
                    self.send_to_window(&msg);
                    return send(json!({"result": "saved", "entry": entry}));
                }
                let v = self.vault.as_mut().unwrap();
                let res = browser::upsert_login(&mut v.data, &url, &user, &pw, new_id);
                let result = match res {
                    Some(browser::Upsert::Added(_)) => "added",
                    Some(browser::Upsert::Updated(_)) => "updated",
                    Some(browser::Upsert::Unchanged(_)) => "unchanged",
                    None => return send(json!({"error": "bad_login"})),
                };
                let saved = v.save();
                self.phone_soon();
                match saved {
                    Ok(()) => send(json!({"result": result, "entry": entry})),
                    Err(e) => send(json!({"error": format!("{e:#}")})),
                }
            }
            "undo" => {
                self.browser_activity();
                self.added.retain(|(_, at)| at.elapsed() < UNDO_FOR);
                let Some(i) = self.added.iter().position(|(id, _)| id.to_string() == s("entry")) else {
                    return send(json!({"error": "too_late"}));
                };
                let (entry, _) = self.added.remove(i);
                if self.window.is_some() {
                    self.send_to_window(&ToWindow::UndoLogin { id: entry });
                    return send(json!({"result": "undone"}));
                }
                let v = self.vault.as_mut().unwrap();
                if !browser::undo_added(&mut v.data, entry) {
                    return send(json!({"error": "changed_since"}));
                }
                let saved = v.save();
                self.phone_soon();
                match saved {
                    Ok(()) => send(json!({"result": "undone"})),
                    Err(e) => send(json!({"error": format!("{e:#}")})),
                }
            }
            _ => send(json!({"error": "unknown_request"})),
        }
    }

    fn finish_pairing(&mut self, approved: bool, id: Value, reply: Sender<Value>) {
        self.pairing = false;
        if !approved {
            let _ = reply.send(json!({"id": id, "paired": false}));
            return;
        }
        let mut raw = [0u8; 32];
        if getrandom::fill(&mut raw).is_err() {
            let _ = reply.send(json!({"id": id, "error": "random"}));
            return;
        }
        let token = Zeroizing::new(raw.iter().map(|b| format!("{b:02x}")).collect::<String>());
        // Merge into the settings file on disk, so other settings aren't overwritten.
        let mut cfg = Config::load();
        cfg.browser_tokens.push(token_hash(&token));
        let _ = cfg.save();
        self.cfg.browser_tokens = cfg.browser_tokens;
        let _ = reply.send(json!({"id": id, "paired": true, "token": token.as_str()}));
    }

    fn lock(&mut self) {
        self.key = None;
        self.vault = None;
        self.clear_clipboard_now();
    }

    fn tick(&mut self) {
        self.phone_tick();
        // While the window is open it runs its own idle timer.
        let idle = Duration::from_secs(self.cfg.lock_minutes.max(1) * 60);
        if self.window.is_none() && self.key.is_some() && self.last_activity.elapsed() > idle {
            self.lock();
        }
        if self.clip.as_ref().is_some_and(|(t, _)| Instant::now() >= *t) {
            self.clear_clipboard_now();
        }
    }

    /// Only wipes the clipboard if it still holds what we put there.
    fn clear_clipboard_now(&mut self) {
        let Some((_, secret)) = self.clip.take() else { return };
        if let Ok(mut cb) = arboard::Clipboard::new()
            && cb.get_text().is_ok_and(|t| *t == **secret)
        {
            let _ = cb.clear();
        }
    }

    fn on_hotkey(&mut self, target: ActiveWindow, has_tray: bool) {
        if self.window.is_some() {
            self.send_to_window(&ToWindow::Hotkey(Target::from(&target)));
            return;
        }
        self.tick(); // apply auto-lock before using the vault
        if let Some(vault) = &self.vault {
            let cands = matcher::find_candidates(&vault.data.entries, &target.info);
            if let Some(i) = matcher::clear_winner(&cands) {
                self.last_activity = Instant::now();
                let e = &vault.data.entries[i];
                if let Ok(actions) = autotype::plan(e, e.sequence()) {
                    std::thread::spawn(move || {
                        let _ = daemon::type_into(&target, false, &actions);
                    });
                    return;
                }
            }
        }
        // Locked, no clear match, or the entry can't be typed: ask in the window.
        self.open_window(Some(target), has_tray);
    }

    fn handle_window_msg(&mut self, msg: ToAgent) {
        match msg {
            ToAgent::Unlocked { key } => {
                self.key = ipc::key_from_hex(&key);
                drop(Zeroizing::new(key));
                self.reload_vault();
                self.last_activity = Instant::now();
                self.phone_soon();
            }
            ToAgent::Saved => {
                self.reload_vault();
                self.phone_soon();
            }
            ToAgent::ConfigChanged => {
                self.cfg = Config::load();
                self.phone_soon();
            }
            ToAgent::SyncPhone => {
                self.phone.asked = true;
                self.phone_soon();
            }
            ToAgent::PhoneMerged(res) => {
                if let Some(job) = self.phone.job.take() {
                    self.on_phone_merged(job, res);
                }
            }
            ToAgent::PhoneBusy => {
                if self.phone.job.take().is_some() {
                    if self.phone.asked {
                        self.phone_status("Save or revert your edit first, then the phone syncs", true);
                    }
                    self.phone_done();
                }
            }
            ToAgent::Locked => self.lock(),
            ToAgent::Copied { text, secs } => {
                let text = Zeroizing::new(text);
                self.clip = (secs > 0).then(|| (Instant::now() + Duration::from_secs(secs), text));
            }
            ToAgent::Quit => self.quitting = true,
        }
    }

    fn send_to_window(&mut self, msg: &ToWindow) {
        if let Some(w) = self.window.as_mut() {
            tray::allow_foreground(w.child.id());
            let _ = ipc::send(&mut w.stdin, msg);
        }
    }

    fn open_window(&mut self, pending: Option<ActiveWindow>, has_tray: bool) {
        if self.window.is_some() {
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let mut child = match Command::new(exe)
            .arg("--window")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(_) => return,
        };
        tray::allow_foreground(child.id());
        let mut stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");

        // The window gets the key directly, so you don't type your password again.
        let key = self.key.as_ref().map(|k| Zeroizing::new(ipc::key_to_hex(k)));
        let init = ToWindow::Init {
            key: key.as_ref().map(|k| k.to_string()),
            pending: pending.as_ref().map(Target::from),
            hotkey_status: self.hotkey_status.clone(),
            has_tray,
            phone: self.phone.status.clone(),
        };
        let _ = ipc::send(&mut stdin, &init);
        if let ToWindow::Init { key: Some(k), .. } = init {
            drop(Zeroizing::new(k));
        }

        let tx = self.tx.clone();
        std::thread::spawn(move || {
            ipc::read_loop::<_, ToAgent>(stdout, |m| {
                let _ = tx.send(Event::FromWindow(m));
            });
            let _ = tx.send(Event::WindowClosed);
        });
        self.window = Some(WindowProc { child, stdin });
    }
}

fn token_hash(token: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// One browser connection: a JSON request per line, answered in order.
fn serve_browser(conn: ferrokey::bridge::Conn, tx: Sender<Event>) {
    use std::io::{BufRead, BufReader, Write};
    let Ok(mut writer) = conn.try_clone() else { return };
    let mut reader = BufReader::new(conn);
    let mut line = Zeroizing::new(String::new());
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let Ok(req) = serde_json::from_str::<Value>(line.trim_end()) else { continue };
        let (rtx, rrx) = channel();
        if tx.send(Event::Browser { req, reply: rtx }).is_err() {
            return;
        }
        // Pairing waits for you to answer the dialog.
        let resp = rrx.recv_timeout(Duration::from_secs(180)).unwrap_or(json!({"error": "timeout"}));
        let mut out = Zeroizing::new(serde_json::to_vec(&resp).unwrap_or_default());
        drop(resp);
        out.push(b'\n');
        if writer.write_all(&out).and_then(|_| writer.flush()).is_err() {
            return;
        }
    }
}

pub fn pretty_hotkey(s: &str) -> String {
    s.split('+')
        .map(|p| {
            let p = p.trim();
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the browser extension relies on: automatic saves only add, and undo only removes those.
    #[test]
    fn browser_saves_and_undoes() {
        let dir = std::env::temp_dir().join(format!("fk-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vault.fkv");
        let kdf = ferrokey::vault::KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 };
        let mut v = Vault::create_with(&path, "pw", kdf).unwrap();
        let old = Uuid::new_v4();
        browser::upsert_login(&mut v.data, "https://old.com", "me", "old", old).unwrap();
        v.save().unwrap();

        let mut a = Agent::new();
        a.vault_path = path.clone();
        a.cfg.phone_sync = false;
        a.cfg.browser_tokens = vec![token_hash("t")];
        a.vault = Some(v);
        let mut ask = |mut req: Value| {
            req["token"] = json!("t");
            req["origin"] = json!(format!("chrome-extension://{}/", ferrokey::bridge::EXTENSION_ID));
            let (tx, rx) = channel();
            a.handle_browser(req, tx, true);
            rx.recv().unwrap()
        };
        let on_disk = || Vault::open(&path, "pw").unwrap().data.entries.len();

        assert_eq!(ask(json!({"type": "hello"}))["undo"], true);
        let save = |url: &str, pw: &str| json!({"type": "save", "url": url, "username": "me", "password": pw, "only_new": true});
        assert_eq!(ask(save("https://old.com", "other"))["result"], "exists");
        let r = ask(save("https://new.com", "x"));
        assert_eq!((r["result"].as_str(), on_disk()), (Some("added"), 2));

        // Not a login the browser added.
        assert_eq!(ask(json!({"type": "undo", "entry": old.to_string()}))["error"], "too_late");
        assert_eq!(ask(json!({"type": "undo", "entry": r["entry"]}))["result"], "undone");
        assert_eq!(on_disk(), 1);
        assert_eq!(ask(json!({"type": "undo", "entry": r["entry"]}))["error"], "too_late");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The whole plug-in path against a real device or emulator that has the phone app:
    /// set FERROKEY_TEST_DIR to a folder with a throwaway vault.fkv and FERROKEY_TEST_PASSWORD, then
    /// `cargo test --bin ferrokey-gui -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a phone or emulator"]
    fn syncs_by_itself_when_plugged_in() {
        std::env::var_os("FERROKEY_TEST_DIR").expect("set FERROKEY_TEST_DIR");
        let pw = std::env::var("FERROKEY_TEST_PASSWORD").unwrap();
        let mut a = Agent::new();
        let pump = |a: &mut Agent, until: &str| {
            let end = Instant::now() + Duration::from_secs(40);
            while Instant::now() < end {
                match a.rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(Event::Phones(d)) => a.on_phones(d),
                    Ok(Event::PhonePulled(r)) => a.on_phone_pulled(r),
                    Ok(Event::PhonePushed { res, rep }) => a.on_phone_pushed(res, rep),
                    _ => {}
                }
                a.tick();
                if !a.phone.busy && a.phone.status.text.contains(until) {
                    println!("{}", a.phone.status.text);
                    return;
                }
            }
            panic!("gave up waiting for {until:?}, last status: {}", a.phone.status.text);
        };
        // Locked: nothing happens, not even looking for phones.
        a.tick();
        assert!(!a.phone.started);

        let v = Vault::open(&a.vault_path, &pw).unwrap();
        a.handle_window_msg(ToAgent::Unlocked { key: ipc::key_to_hex(&v.key()) });
        pump(&mut a, "synced");

        // A login saved from the browser goes over without pressing anything.
        let v = a.vault.as_mut().unwrap();
        browser::upsert_login(&mut v.data, "https://example.org/login", "agent", "pw", Uuid::new_v4()).unwrap();
        v.save().unwrap();
        a.phone_soon();
        pump(&mut a, "1 login to the phone");
        a.phone.tracker.stop();
    }
}
