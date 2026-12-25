//! Keeps a copy of unsaved work, so a crash or power cut costs at most a few seconds of typing.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::docx;
use crate::file::write_atomic;
use crate::model::Doc;

const EVERY: Duration = Duration::from_secs(20);

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct Info {
    /// The file being edited, if it had been saved before.
    pub path: Option<PathBuf>,
    /// Content of the original file that this copy doesn't have.
    pub lost: Vec<String>,
}

/// Work left behind by a session that didn't end properly.
#[derive(Clone, Debug)]
pub struct Found {
    pub info: Info,
    pub file: PathBuf,
}

/// This window's recovery copy. While the lock is held, other windows know we are still running.
pub struct Recovery {
    base: PathBuf,
    lock: Option<File>,
    saved: u64,
    last: Instant,
    job: Option<JoinHandle<()>>,
}

pub fn folder() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").or_else(|| std::env::var_os("HOME"))?;
    Some(PathBuf::from(base).join("FerroDoc").join("recovery"))
}

impl Recovery {
    pub fn new(dir: &Path) -> Self {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
        let base = dir.join(format!("{}-{now}", std::process::id()));
        let lock = fs::create_dir_all(dir).and_then(|()| File::create(base.with_extension("lock"))).ok();
        let lock = lock.filter(|f| f.try_lock().is_ok());
        Self { base, lock, saved: 0, last: Instant::now(), job: None }
    }

    /// Save a copy in the background if there is something new and enough time has passed.
    /// Returns when to look again.
    pub fn tick(&mut self, doc: &Doc, revision: u64, dirty: bool, info: &Info) -> Option<Duration> {
        if self.lock.is_none() || !dirty || revision == self.saved {
            return None;
        }
        if let Some(wait) = EVERY.checked_sub(self.last.elapsed()).filter(|w| !w.is_zero()) {
            return Some(wait);
        }
        self.write(doc, revision, info);
        None
    }

    pub fn write(&mut self, doc: &Doc, revision: u64, info: &Info) {
        self.finish();
        (self.saved, self.last) = (revision, Instant::now());
        let (doc, info, base) = (doc.clone(), info.clone(), self.base.clone());
        self.job = Some(std::thread::spawn(move || {
            let Ok(bytes) = docx::write(&doc) else { return };
            // The note goes last: without it the copy isn't offered.
            if write_atomic(&base.with_extension("docx"), &bytes).is_ok()
                && let Ok(note) = serde_json::to_vec(&info)
            {
                _ = write_atomic(&base.with_extension("json"), &note);
            }
        }));
    }

    pub fn finish(&mut self) {
        if let Some(j) = self.job.take() {
            _ = j.join();
        }
    }

    /// The work is saved or was thrown away on purpose: drop the copy.
    pub fn clear(&mut self) {
        self.finish();
        self.saved = 0;
        self.last = Instant::now();
        for ext in ["json", "docx"] {
            _ = fs::remove_file(self.base.with_extension(ext));
        }
    }
}

impl Drop for Recovery {
    fn drop(&mut self) {
        // If the program is crashing, the copy is exactly what the user needs next time.
        if std::thread::panicking() {
            return;
        }
        // Otherwise the window closed normally, after the user dealt with unsaved work.
        self.clear();
        self.lock = None;
        _ = fs::remove_file(self.base.with_extension("lock"));
    }
}

/// Copies whose window is no longer running.
pub fn orphans(dir: &Path) -> Vec<Found> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let lock = e.path();
        if lock.extension().is_none_or(|x| x != "lock") || File::open(&lock).is_ok_and(|f| f.try_lock().is_err()) {
            continue;
        }
        let file = lock.with_extension("docx");
        let info = fs::read(lock.with_extension("json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
        match info.filter(|_| file.is_file()) {
            Some(info) => out.push(Found { info, file }),
            None => discard(&file),
        }
    }
    out
}

pub fn discard(file: &Path) {
    for ext in ["json", "docx", "lock"] {
        _ = fs::remove_file(file.with_extension(ext));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_dead_sessions_are_offered() {
        let dir = std::env::temp_dir().join(format!("ferrodoc-recovery-{}", std::process::id()));
        let doc = crate::docx::full_example();
        let info = Info { path: Some("C:/x.docx".into()), lost: vec!["comments".into()] };
        let mut live = Recovery::new(&dir);
        assert!(live.tick(&doc, 5, true, &info).is_some(), "waits before the first copy");
        assert!(live.tick(&doc, 5, false, &info).is_none());
        live.write(&doc, 5, &info);
        live.finish();
        assert!(orphans(&dir).is_empty());

        // A crash: the lock goes away but the files stay.
        live.lock = None;
        let found = orphans(&dir);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].info, info);
        assert!(crate::file::open(&found[0].file).is_ok());
        discard(&found[0].file);
        assert!(orphans(&dir).is_empty());

        drop(live);
        drop(Recovery::new(&dir));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(dir).unwrap();
    }
}
