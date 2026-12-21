//! Turns an entry + sequence into keystrokes.

use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use zeroize::Zeroizing;

use crate::entry::Entry;
use crate::sequence::{Field, KeyName, Token, parse};

#[derive(Debug)]
pub enum Action {
    Type(Zeroizing<String>),
    Key(KeyName),
    ClearField,
    Delay(u64),
}

/// Current TOTP code from an otpauth:// URI or a bare base32 secret.
pub fn totp_code(spec: &str) -> Result<String> {
    use totp_rs::{Algorithm, Secret, TOTP};
    let spec = spec.trim();
    if spec.is_empty() {
        bail!("this entry has no TOTP secret");
    }
    let totp = if spec.starts_with("otpauth://") {
        TOTP::from_url_unchecked(spec).map_err(|e| anyhow!("bad otpauth URI: {e:?}"))?
    } else {
        let bytes = Secret::Encoded(spec.replace(' ', "").to_uppercase())
            .to_bytes()
            .map_err(|e| anyhow!("bad base32 TOTP secret: {e:?}"))?;
        TOTP::new_unchecked(Algorithm::SHA1, 6, 1, 30, bytes, None, String::new())
    };
    totp.generate_current().context("system clock error")
}

/// Resolve the sequence against the entry. Fails early (before anything is typed)
/// if a placeholder can't be filled, so you never get half a login typed.
pub fn plan(entry: &Entry, sequence: &str) -> Result<Vec<Action>> {
    let mut out = Vec::new();
    for tok in parse(sequence)? {
        out.push(match tok {
            Token::Text(t) => Action::Type(Zeroizing::new(t)),
            Token::Key(k) => Action::Key(k),
            Token::ClearField => Action::ClearField,
            Token::Delay(ms) => Action::Delay(ms),
            Token::Field(f) => {
                let v = match f {
                    Field::Username => entry.login_name().to_string(),
                    Field::Email => entry.email.clone(),
                    Field::Password => entry.password.clone(),
                    Field::Title => entry.title.clone(),
                    Field::Url => entry.urls.first().cloned().unwrap_or_default(),
                    Field::Totp => totp_code(&entry.totp)?,
                };
                Action::Type(Zeroizing::new(v))
            }
        });
    }
    Ok(out)
}

/// Send the keystrokes to whatever window has focus.
/// Text is sent as Unicode characters, so it works with any keyboard layout.
pub fn execute(actions: &[Action], step_delay_ms: u64) -> Result<()> {
    let mut enigo = Enigo::new(&Settings::default()).map_err(|e| anyhow!("can't simulate input: {e:?}"))?;
    let err = |e| anyhow!("typing failed: {e:?}");
    for a in actions {
        match a {
            Action::Type(t) => {
                // Char by char with a tiny pause: some login forms (and games) drop fast input.
                let mut buf = [0u8; 4];
                for ch in t.chars() {
                    enigo.text(ch.encode_utf8(&mut buf)).map_err(err)?;
                    sleep(Duration::from_millis(4));
                }
            }
            Action::Key(k) => {
                let key = match k {
                    KeyName::Tab => Key::Tab,
                    KeyName::Enter => Key::Return,
                    KeyName::Space => Key::Space,
                    KeyName::Backspace => Key::Backspace,
                    KeyName::Escape => Key::Escape,
                };
                enigo.key(key, Direction::Click).map_err(err)?;
            }
            Action::ClearField => {
                enigo.key(Key::Control, Direction::Press).map_err(err)?;
                enigo.key(Key::Unicode('a'), Direction::Click).map_err(err)?;
                enigo.key(Key::Control, Direction::Release).map_err(err)?;
                enigo.key(Key::Backspace, Direction::Click).map_err(err)?;
            }
            Action::Delay(ms) => sleep(Duration::from_millis(*ms)),
        }
        sleep(Duration::from_millis(step_delay_ms));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_uses_email_fallback_and_fails_on_missing_totp() {
        let mut e = Entry::new("X");
        e.email = "me@proton.me".into();
        e.password = "pw".into();
        let p = plan(&e, "{USERNAME}{TAB}{PASSWORD}").unwrap();
        match &p[0] {
            Action::Type(t) => assert_eq!(t.as_str(), "me@proton.me"),
            other => panic!("{other:?}"),
        }
        assert!(plan(&e, "{TOTP}").is_err());
    }

    #[test]
    fn totp_from_secret_and_uri() {
        let code = totp_code("JBSWY3DPEHPK3PXP").unwrap();
        assert_eq!(code.len(), 6);
        let code = totp_code("otpauth://totp/Test:me?secret=JBSWY3DPEHPK3PXP&issuer=Test").unwrap();
        assert_eq!(code.len(), 6);
    }
}
