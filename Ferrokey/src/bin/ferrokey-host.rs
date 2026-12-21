//! Native messaging host. The browser starts this when the ferrokey extension
//! connects; it relays messages to the running ferrokey app over a local pipe.
//! It holds no secrets itself and starts the ferrokey tray app if it isn't running.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use ferrokey::bridge;

fn read_native(stdin: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match stdin.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let n = u32::from_le_bytes(len) as usize;
    if n > 1024 * 1024 {
        return Err(io::Error::other("message too large"));
    }
    let mut buf = vec![0u8; n];
    stdin.read_exact(&mut buf)?;
    Ok(Some(buf))
}

fn write_native(stdout: &mut impl Write, msg: &[u8]) -> io::Result<()> {
    stdout.write_all(&(msg.len() as u32).to_le_bytes())?;
    stdout.write_all(msg)?;
    stdout.flush()
}

/// Connect to the ferrokey app, starting it in the tray if needed.
fn connect() -> io::Result<bridge::Conn> {
    if let Ok(c) = bridge::connect() {
        return Ok(c);
    }
    if let Ok(exe) = std::env::current_exe() {
        let gui = exe.with_file_name(if cfg!(windows) { "ferrokey-gui.exe" } else { "ferrokey-gui" });
        let _ = std::process::Command::new(gui)
            .arg("--tray")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
    let start = Instant::now();
    loop {
        match bridge::connect() {
            Ok(c) => return Ok(c),
            Err(e) if start.elapsed() > Duration::from_secs(8) => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(150)),
        }
    }
}

fn main() {
    // Chromium passes the calling extension's origin as the first argument.
    let origin = std::env::args().nth(1).unwrap_or_default();
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let mut conn: Option<(bridge::Conn, BufReader<bridge::Conn>)> = None;

    while let Ok(Some(raw)) = read_native(&mut stdin) {
        let Ok(mut req) = serde_json::from_slice::<Value>(&raw) else { continue };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        req["origin"] = Value::String(origin.clone());

        let reply = (|| -> io::Result<Vec<u8>> {
            if conn.is_none() {
                let c = connect()?;
                let r = BufReader::new(c.try_clone()?);
                conn = Some((c, r));
            }
            let (w, r) = conn.as_mut().unwrap();
            let mut line = serde_json::to_vec(&req)?;
            line.push(b'\n');
            w.write_all(&line)?;
            w.flush()?;
            let mut resp = Vec::new();
            if r.read_until(b'\n', &mut resp)? == 0 {
                return Err(io::Error::other("ferrokey closed the connection"));
            }
            Ok(resp)
        })();

        let out = match reply {
            Ok(mut resp) => {
                while resp.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
                    resp.pop();
                }
                resp
            }
            Err(e) => {
                conn = None; // reconnect on the next message
                serde_json::to_vec(&json!({"id": id, "error": "app_unavailable", "detail": e.to_string()})).unwrap()
            }
        };
        // Wipe the request (it may hold a password being saved).
        let mut raw = raw;
        raw.iter_mut().for_each(|b| *b = 0);
        if write_native(&mut stdout, &out).is_err() {
            break;
        }
    }
}
