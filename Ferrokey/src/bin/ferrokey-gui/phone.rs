//! Phone sync, background side: notices phones being plugged in and runs the slow USB
//! steps on their own threads. The merge itself happens wherever the vault is open
//! (the window if there is one, otherwise the background process).

use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrokey::adb::{Adb, Device, parse_devices};
use ferrokey::sync::{self, Job, Pulled};

use crate::agent::Event;

/// The running `adb track-devices`, stopped again when ferrokey quits.
#[derive(Clone, Default)]
pub struct Tracker(Arc<Mutex<Option<std::process::Child>>>);

impl Tracker {
    pub fn start(&self, tx: Sender<Event>) {
        let slot = self.0.clone();
        std::thread::spawn(move || {
            loop {
                // Not installed (yet)? Look again now and then.
                let Some(adb) = Adb::find() else {
                    std::thread::sleep(Duration::from_secs(60));
                    continue;
                };
                if let Ok(mut child) = adb.track() {
                    let out = child.stdout.take();
                    *slot.lock().unwrap() = Some(child);
                    if let Some(out) = out {
                        read_updates(out, |d| tx.send(Event::Phones(d)).is_ok());
                    }
                    if let Some(mut c) = slot.lock().unwrap().take() {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                    if tx.send(Event::Phones(Vec::new())).is_err() {
                        return;
                    }
                }
                std::thread::sleep(Duration::from_secs(5));
            }
        });
    }

    pub fn stop(&self) {
        if let Some(c) = self.0.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
    }
}

/// Drops '\r': adb on Windows adds them without counting them in the length.
struct NoCr<R>(R);

impl<R: Read> Read for NoCr<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            let n = self.0.read(buf)?;
            let mut kept = 0;
            for i in 0..n {
                if buf[i] != b'\r' {
                    buf[kept] = buf[i];
                    kept += 1;
                }
            }
            if kept > 0 || n == 0 {
                return Ok(kept);
            }
        }
    }
}

/// Each update is 4 hex digits with the length, then the device list.
fn read_updates(r: impl Read, mut on: impl FnMut(Vec<Device>) -> bool) {
    let mut r = NoCr(r);
    let mut len = [0u8; 4];
    while r.read_exact(&mut len).is_ok() {
        let Some(n) = std::str::from_utf8(&len).ok().and_then(|s| usize::from_str_radix(s, 16).ok()) else { return };
        let mut body = vec![0u8; n];
        if r.read_exact(&mut body).is_err() || !on(parse_devices(&String::from_utf8_lossy(&body))) {
            return;
        }
    }
}

pub fn pull(serial: String, vault: PathBuf, tx: Sender<Event>) {
    std::thread::spawn(move || {
        let res = match Adb::find() {
            Some(adb) => sync::pull(&adb, &serial, &vault).map_err(|e| format!("{e:#}")),
            None => Err("adb isn't installed".into()),
        };
        let _ = tx.send(Event::PhonePulled(res));
    });
}

pub fn push(job: Job, vault: PathBuf, needed: bool, rep: sync::Report, tx: Sender<Event>) {
    std::thread::spawn(move || {
        let res = match Adb::find() {
            Some(adb) => sync::push(&adb, &job, &vault, needed).map_err(|e| format!("{e:#}")),
            None => Err("adb isn't installed".into()),
        };
        let _ = tx.send(Event::PhonePushed { res, rep });
    });
}

/// What to tell the user when there's nothing to merge.
pub fn explain(p: &Pulled) -> Option<(&'static str, bool)> {
    match p {
        Pulled::NoApp => Some(("The Ferrokey app isn't installed on this phone", true)),
        Pulled::NeverOpened => Some(("Open Ferrokey on your phone once, then it syncs", true)),
        Pulled::UpToDate => Some(("Phone is up to date", false)),
        Pulled::Ready(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plug_in_and_out() {
        let mut seen = Vec::new();
        // What adb.exe really prints: plugged in, unplugged, plugged in again.
        read_updates(&b"000eabc123\tdevice\r\n0000000eabc123\tdevice\r\n"[..], |d| {
            seen.push(d.len());
            true
        });
        assert_eq!(seen, [1, 0, 1]);
    }
}
