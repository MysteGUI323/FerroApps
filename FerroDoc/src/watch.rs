//! Notices when another program changes the file that is open.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use eframe::egui;

const EVERY: Duration = Duration::from_millis(600);

type Stamp = (SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// A version of a file. Sync programs touch files without changing them, so the content counts.
#[derive(Clone, PartialEq)]
pub struct Version {
    path: PathBuf,
    stamp: Stamp,
    hash: u64,
}

impl Version {
    pub fn of(path: &Path) -> Option<Self> {
        let stamp = stamp(path)?;
        let mut h = DefaultHasher::new();
        std::fs::read(path).ok()?.hash(&mut h);
        Some(Self { path: path.to_path_buf(), stamp, hash: h.finish() })
    }
}

#[derive(Default)]
struct State {
    known: Option<Version>,
    changed: bool,
}

impl State {
    /// Take note of a newer version, if there still is the same file to look at.
    fn see(&mut self, now: Version) {
        if let Some(k) = self.known.as_mut().filter(|k| k.path == now.path) {
            self.changed |= k.hash != now.hash;
            *k = now;
        }
    }
}

pub struct Watch(Arc<Mutex<State>>);

impl Watch {
    pub fn new(ctx: egui::Context) -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let weak = Arc::downgrade(&state);
        // Its own thread, because files on a network can take long to answer.
        std::thread::spawn(move || {
            let mut last = None;
            loop {
                std::thread::sleep(EVERY);
                let Some(state) = weak.upgrade() else { return };
                let Some(known) = lock(&state).known.clone() else { continue };
                let now = stamp(&known.path);
                // Wait until it stays the same for a moment: it may still be being written.
                if now.is_some() && now != Some(known.stamp) && now == last
                    && let Some(v) = Version::of(&known.path)
                {
                    let mut s = lock(&state);
                    s.see(v);
                    if s.changed {
                        ctx.request_repaint();
                    }
                }
                last = now;
            }
        });
        Self(state)
    }

    /// Start watching the file that this version is of. `None` stops watching.
    pub fn set(&self, known: Option<Version>) {
        *lock(&self.0) = State { known, changed: false };
    }

    /// Whether the file has changed since this was last asked.
    pub fn changed(&self) -> bool {
        std::mem::take(&mut lock(&self.0).changed)
    }

    /// Like `changed`, but looks at the file right now.
    pub fn check(&self) -> bool {
        let known = lock(&self.0).known.clone();
        if let Some(k) = known
            && stamp(&k.path).is_some_and(|s| s != k.stamp)
            && let Some(v) = Version::of(&k.path)
        {
            lock(&self.0).see(v);
        }
        self.changed()
    }
}

fn lock(s: &Mutex<State>) -> MutexGuard<'_, State> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}
