#![cfg_attr(not(windows), allow(dead_code))]
//! ferrokey core: vault, import, matching and auto-type. Used by the CLI and the GUI.

pub mod adb;
pub mod autotype;
pub mod bridge;
pub mod browser;
pub mod config;
pub mod daemon;
pub mod entry;
pub mod hotkey;
pub mod import;
pub mod matcher;
pub mod prompt;
pub mod sequence;
pub mod sync;
pub mod vault;
pub mod window;

use anyhow::{Result, bail};

pub fn generate_password(len: usize, symbols: bool) -> Result<String> {
    const ALNUM: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    const SYMS: &[u8] = b"!@#$%^&*-_=+?";
    if !(8..=256).contains(&len) {
        bail!("length must be between 8 and 256");
    }
    let mut set = ALNUM.to_vec();
    if symbols {
        set.extend_from_slice(SYMS);
    }
    // Rejection sampling so every character is equally likely.
    let limit = 256 - (256 % set.len());
    let mut out = String::with_capacity(len);
    while out.len() < len {
        let mut buf = [0u8; 64];
        getrandom::fill(&mut buf).map_err(|e| anyhow::anyhow!("random generator failed: {e}"))?;
        for b in buf {
            if (b as usize) < limit && out.len() < len {
                out.push(set[b as usize % set.len()] as char);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn generated_passwords() {
        let p = super::generate_password(32, false).unwrap();
        assert_eq!(p.len(), 32);
        assert!(p.chars().all(|c| c.is_ascii_alphanumeric()));
        assert!(super::generate_password(4, true).is_err());
    }
}
