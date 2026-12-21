//! Talks to the phone over USB with Android's `adb` tool (needs USB debugging).

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};

use crate::sync::sha256_hex;

const PACKAGE: &str = "com.mystegui.ferrokey";
/// The phone app's own folder. Only it and USB debugging can get in here (Android 11+).
const DIR: &str = "/sdcard/Android/data/com.mystegui.ferrokey/files";

pub struct Adb {
    exe: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub serial: String,
    /// False = plugged in, but USB debugging isn't allowed for this PC yet.
    pub ready: bool,
}

#[derive(Debug, PartialEq)]
pub enum Probe {
    NoApp,
    NeverOpened,
    NoVault,
    /// SHA-256 of the phone's vault file.
    Vault(String),
}

impl Adb {
    /// On PATH, or where Android Studio and winget put it.
    pub fn find() -> Option<Self> {
        let name = if cfg!(windows) { "adb.exe" } else { "adb" };
        let mut dirs: Vec<PathBuf> =
            std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        for k in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
            if let Some(d) = std::env::var_os(k) {
                dirs.push(PathBuf::from(d).join("platform-tools"));
            }
        }
        if let Some(local) = dirs::data_local_dir() {
            dirs.push(local.join("Android/Sdk/platform-tools"));
            if let Ok(pkgs) = std::fs::read_dir(local.join("Microsoft/WinGet/Packages")) {
                dirs.extend(
                    pkgs.flatten()
                        .filter(|d| d.file_name().to_string_lossy().starts_with("Google.PlatformTools_"))
                        .map(|d| d.path().join("platform-tools")),
                );
            }
        }
        // Absolute folders only: never run an adb.exe from wherever we were started.
        dirs.into_iter().filter(|d| d.is_absolute()).map(|d| d.join(name)).find(|p| p.is_file()).map(|exe| Self { exe })
    }

    /// One command, without flashing a console window from the desktop app.
    fn command(&self) -> Command {
        #[allow(unused_mut)]
        let mut c = Command::new(&self.exe);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        c.stdin(Stdio::null());
        c
    }

    fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        let out = self.command().args(args).output().context("couldn't run adb")?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let err = err.trim().trim_start_matches("adb: ").trim_start_matches("error: ");
            bail!("the phone didn't answer ({})", err.lines().next().unwrap_or("unknown error"));
        }
        Ok(out.stdout)
    }

    fn shell(&self, serial: &str, script: &str) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.run(&["-s", serial, "shell", script])?).trim().to_string())
    }

    pub fn devices(&self) -> Result<Vec<Device>> {
        let out = self.run(&["devices"])?;
        Ok(parse_devices(&String::from_utf8_lossy(&out)))
    }

    /// Keeps running and prints the device list every time something is plugged in or out.
    pub fn track(&self) -> Result<Child> {
        self.command()
            .arg("track-devices")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("couldn't run adb")
    }

    pub fn probe(&self, serial: &str) -> Result<Probe> {
        let out = self.shell(
            serial,
            &format!(
                "if [ -f {DIR}/vault.fkv ]; then sha256sum < {DIR}/vault.fkv; \
                 elif [ -d {DIR} ]; then echo novault; \
                 elif pm path {PACKAGE} >/dev/null 2>&1; then echo neveropened; else echo noapp; fi"
            ),
        )?;
        match out.as_str() {
            "novault" => Ok(Probe::NoVault),
            "neveropened" => Ok(Probe::NeverOpened),
            "noapp" => Ok(Probe::NoApp),
            s => hash_of(s).map(Probe::Vault).ok_or_else(|| anyhow!("couldn't read the vault on the phone")),
        }
    }

    pub fn pull(&self, serial: &str) -> Result<Vec<u8>> {
        self.run(&["-s", serial, "exec-out", &format!("cat {DIR}/vault.fkv")])
    }

    /// Replace the phone's vault, but only if it's still the file we read (`old` hash, None = no file).
    /// The new file is complete and checked before it takes the old one's place. False = it changed.
    pub fn replace(&self, serial: &str, bytes: &[u8], old: Option<&str>) -> Result<bool> {
        let tmp = std::env::temp_dir().join(format!("ferrokey-{}.fkv", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, bytes)?; // encrypted, like the vault itself
        let pushed = self.run(&["-s", serial, "push", &tmp.to_string_lossy(), &format!("{DIR}/incoming.tmp")]);
        let _ = std::fs::remove_file(&tmp);
        pushed?;
        let still = match old {
            Some(h) => format!("sha256sum < {DIR}/vault.fkv | grep -q ^{h}"),
            None => format!("[ ! -e {DIR}/vault.fkv ]"),
        };
        let new = sha256_hex(bytes);
        let out = self.shell(
            serial,
            &format!(
                "if ! sha256sum < {DIR}/incoming.tmp | grep -q ^{new}; then echo damaged; \
                 elif ! {{ {still}; }}; then echo changed; \
                 elif mv -f {DIR}/incoming.tmp {DIR}/vault.fkv; then echo done; else echo failed; fi; \
                 rm -f {DIR}/incoming.tmp"
            ),
        )?;
        match out.lines().next().unwrap_or("").trim() {
            "done" => Ok(true),
            "changed" => Ok(false),
            other => bail!("couldn't write the vault to the phone ({other})"),
        }
    }
}

fn hash_of(s: &str) -> Option<String> {
    let h = s.split_whitespace().next()?;
    (h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())).then(|| h.to_string())
}

/// Reads `adb devices` and `adb track-devices` lines: "<serial>\t<state>".
pub fn parse_devices(text: &str) -> Vec<Device> {
    text.lines()
        .filter_map(|l| {
            let (serial, state) = l.split_once('\t')?;
            let state = state.trim();
            matches!(state, "device" | "unauthorized")
                .then(|| Device { serial: serial.trim().to_string(), ready: state == "device" })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_lines() {
        let d = parse_devices("List of devices attached\nabc123\tdevice\r\nxyz\tunauthorized\nold\toffline\n\n");
        assert_eq!(
            d,
            [Device { serial: "abc123".into(), ready: true }, Device { serial: "xyz".into(), ready: false }]
        );
        assert!(hash_of("sha256sum: No such file").is_none());
    }
}
