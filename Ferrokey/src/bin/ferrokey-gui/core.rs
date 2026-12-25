//! Window-process state. Talks to the background process over stdin/stdout.

use std::io::{BufRead, BufReader, Stdout};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui;
use uuid::Uuid;
use zeroize::Zeroizing;

use ferrokey::autotype;
use ferrokey::config::Config;
use ferrokey::daemon;
use ferrokey::vault::Vault;
use ferrokey::window::ActiveWindow;

use crate::ipc::{self, PhoneStatus, ToAgent, ToWindow};

pub enum AppEvent {
    Hotkey(ActiveWindow),
    Open,
    Lock,
    Quit,
    SaveLogin { url: String, username: String, password: Zeroizing<String>, id: Uuid },
    UndoLogin { id: Uuid },
    Activity,
    MergePhone { file: Option<PathBuf>, unchanged: bool, last_sync: Option<i64> },
    Phone { status: PhoneStatus, show: bool },
}

/// Lets background threads wake the window.
#[derive(Clone, Default)]
pub struct Waker(Arc<Mutex<Option<egui::Context>>>);

impl Waker {
    pub fn set(&self, ctx: Option<egui::Context>) {
        *self.0.lock().unwrap() = ctx;
    }
    pub fn wake(&self) {
        if let Some(ctx) = self.0.lock().unwrap().as_ref() {
            ctx.request_repaint();
        }
    }
}

pub struct Core {
    pub cfg: Config,
    pub vault_path: PathBuf,
    pub vault: Option<Vault>,
    pub events: Receiver<AppEvent>,
    pub waker: Waker,
    pub hotkey_status: Result<String, String>,
    pub status_tx: Sender<String>,
    pub status_rx: Receiver<String>,
    pub last_activity: Instant,
    /// Hotkey press that opened this window (picker or unlock).
    pub pending: Option<ActiveWindow>,
    pub quit: bool,
    pub has_tray: bool,
    pub phone: PhoneStatus,
    out: Stdout,
    typing: Vec<JoinHandle<()>>,
}

impl Core {
    /// Reads the start-up message from the background process, then keeps listening.
    pub fn connect() -> Self {
        let cfg = Config::load();
        let vault_path = cfg.vault_path().unwrap_or_else(|_| PathBuf::from("vault.fkv"));
        let (events_tx, events) = channel();
        let (status_tx, status_rx) = channel();
        let waker = Waker::default();

        let mut reader = BufReader::new(std::io::stdin());
        let mut first = Zeroizing::new(String::new());
        let init = reader
            .read_line(&mut first)
            .ok()
            .and_then(|_| serde_json::from_str::<ToWindow>(first.trim_end()).ok());

        let (mut vault, mut pending, mut hotkey_status, mut has_tray) =
            (None, None, Err("background process not running".to_string()), false);
        let mut phone = PhoneStatus { text: String::new(), error: false };
        if let Some(ToWindow::Init { key, pending: p, hotkey_status: hs, has_tray: t, phone: ph }) = init {
            phone = ph;
            if let Some(k) = key.as_deref().and_then(ipc::key_from_hex) {
                vault = Vault::open_with_key(&vault_path, k).ok();
            }
            drop(key.map(Zeroizing::new));
            pending = p.map(ActiveWindow::from);
            hotkey_status = hs;
            has_tray = t;

            let w = waker.clone();
            std::thread::spawn(move || {
                ipc::read_loop::<_, ToWindow>(reader, |m| {
                    let ev = match m {
                        ToWindow::Hotkey(t) => AppEvent::Hotkey(t.into()),
                        ToWindow::Open => AppEvent::Open,
                        ToWindow::Lock => AppEvent::Lock,
                        ToWindow::Quit => AppEvent::Quit,
                        ToWindow::SaveLogin { url, username, password, id } => {
                            AppEvent::SaveLogin { url, username, password: Zeroizing::new(password), id }
                        }
                        ToWindow::UndoLogin { id } => AppEvent::UndoLogin { id },
                        ToWindow::Activity => AppEvent::Activity,
                        ToWindow::MergePhone { file, unchanged, last_sync } => {
                            AppEvent::MergePhone { file, unchanged, last_sync }
                        }
                        ToWindow::Phone { status, show } => AppEvent::Phone { status, show },
                        ToWindow::Init { .. } => return,
                    };
                    let _ = events_tx.send(ev);
                    w.wake();
                });
            });
        }

        Self {
            cfg,
            vault_path,
            vault,
            events,
            waker,
            hotkey_status,
            status_tx,
            status_rx,
            last_activity: Instant::now(),
            pending,
            quit: false,
            has_tray,
            phone,
            out: std::io::stdout(),
            typing: Vec::new(),
        }
    }

    pub fn tell(&mut self, msg: &ToAgent) {
        let _ = ipc::send(&mut self.out, msg);
    }

    /// Call after unlocking (or changing the master password) so the tray stays unlocked.
    pub fn on_unlocked(&mut self) {
        if let Some(v) = &self.vault {
            let key = Zeroizing::new(ipc::key_to_hex(&v.key()));
            let msg = ToAgent::Unlocked { key: key.to_string() };
            self.tell(&msg);
            if let ToAgent::Unlocked { key } = msg {
                drop(Zeroizing::new(key));
            }
        }
    }

    pub fn lock(&mut self) {
        self.vault = None;
        self.tell(&ToAgent::Locked);
    }

    /// Call after every successful vault save, so the tray and browser see the change.
    pub fn saved(&mut self) {
        self.tell(&ToAgent::Saved);
    }

    pub fn config_changed(&mut self) {
        self.tell(&ToAgent::ConfigChanged);
    }

    pub fn tell_quit(&mut self) {
        self.tell(&ToAgent::Quit);
    }

    pub fn tick(&mut self) {
        let idle = Duration::from_secs(self.cfg.lock_minutes.max(1) * 60);
        if self.vault.is_some() && self.last_activity.elapsed() > idle {
            self.lock();
            let _ = self.status_tx.send("Locked after being idle".into());
        }
    }

    pub fn next_tick_in(&self) -> Duration {
        Duration::from_secs(30)
    }

    pub fn copy_secret(&mut self, text: &str) -> anyhow::Result<()> {
        let mut cb = arboard::Clipboard::new()?;
        #[cfg(windows)]
        {
            // Keep passwords out of Win+V history and cloud clipboard sync.
            use arboard::SetExtWindows;
            cb.set().exclude_from_history().exclude_from_cloud().text(text)?;
        }
        #[cfg(not(windows))]
        cb.set_text(text)?;
        // The background process wipes it later, even if this window is closed by then.
        let secs = self.cfg.clipboard_clear_secs;
        let msg = ToAgent::Copied { text: text.to_string(), secs };
        self.tell(&msg);
        if let ToAgent::Copied { text, .. } = msg {
            drop(Zeroizing::new(text));
        }
        Ok(())
    }

    /// Typing runs on its own thread so the window stays responsive.
    pub fn type_entry(&mut self, idx: usize, target: ActiveWindow, refocus: bool) {
        let Some(vault) = &self.vault else { return };
        let e = &vault.data.entries[idx];
        let actions = match autotype::plan(e, e.sequence()) {
            Ok(a) => a,
            Err(err) => {
                let _ = self.status_tx.send(format!("!Can't type \"{}\": {err:#}", e.title));
                return;
            }
        };
        let title = e.title.clone();
        let tx = self.status_tx.clone();
        let waker = self.waker.clone();
        self.typing.retain(|h| !h.is_finished());
        self.typing.push(std::thread::spawn(move || {
            let msg = match daemon::type_into(&target, refocus, &actions) {
                Ok(()) => format!("Typed \"{title}\""),
                Err(err) => format!("!{err:#}"),
            };
            let _ = tx.send(msg);
            waker.wake();
        }));
    }

    /// Let any auto-type in progress finish before the process exits.
    pub fn finish_typing(&mut self) {
        for h in self.typing.drain(..) {
            let _ = h.join();
        }
    }
}
