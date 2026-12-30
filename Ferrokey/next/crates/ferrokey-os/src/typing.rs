//! Typing into whatever window has the focus. The clipboard is never used.

use std::thread::sleep;
use std::time::Duration;
use std::{fmt, io};

use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use ferrokey_core::sequence::{Action, KeyName};

/// Some login forms (and games) drop faster input.
const PER_CHARACTER: Duration = Duration::from_millis(4);

/// Text is sent as Unicode characters, so it works with any keyboard layout.
pub fn execute(actions: &[Action], step_delay: Duration) -> io::Result<()> {
    check(actions)?;
    let mut enigo = Enigo::new(&Settings::default()).map_err(failed)?;
    for action in actions {
        match action {
            Action::Type(text) => {
                let mut buf = [0; 4];
                for c in text.chars() {
                    match as_key(c) {
                        Some(key) => enigo.key(key, Direction::Click),
                        // One call to Windows per character, so nothing comes between the halves of an emoji.
                        None => enigo.text(c.encode_utf8(&mut buf)),
                    }
                    .map_err(failed)?;
                    sleep(PER_CHARACTER);
                }
            }
            Action::Key(name) => enigo.key(key(name), Direction::Click).map_err(failed)?,
            Action::ClearField => {
                enigo.key(Key::Control, Direction::Press).map_err(failed)?;
                enigo.key(Key::Unicode('a'), Direction::Click).map_err(failed)?;
                enigo.key(Key::Control, Direction::Release).map_err(failed)?;
                enigo.key(Key::Backspace, Direction::Click).map_err(failed)?;
            }
            Action::Delay(ms) => sleep(Duration::from_millis(*ms)),
        }
        sleep(step_delay);
    }
    Ok(())
}

fn failed(e: impl fmt::Display) -> io::Error {
    io::Error::other(format!("typing failed: {e}"))
}

/// enigo refuses this character only when it gets there, with half a login typed.
fn check(actions: &[Action]) -> io::Result<()> {
    if actions.iter().any(|a| matches!(a, Action::Type(text) if text.contains('\0'))) {
        let message = "the text has a character that can't be typed; nothing was typed";
        return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
    }
    Ok(())
}

/// Characters that are keys. As text, enigo would press the key and send the character as well.
fn as_key(c: char) -> Option<Key> {
    match c {
        '\n' => Some(Key::Return),
        '\t' => Some(Key::Tab),
        _ => None,
    }
}

fn key(name: &KeyName) -> Key {
    match name {
        KeyName::Tab => Key::Tab,
        KeyName::Enter => Key::Return,
        KeyName::Space => Key::Space,
        KeyName::Backspace => Key::Backspace,
        KeyName::Escape => Key::Escape,
    }
}

/// `execute` isn't called here, as it would type into the user's windows.
#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::*;

    #[test]
    fn what_cannot_be_typed_is_refused_beforehand() {
        let text = |t: &str| Action::Type(Zeroizing::new(t.into()));
        check(&[text("pässwörd 🔑 "), Action::Key(KeyName::Tab), Action::ClearField, Action::Delay(5)]).unwrap();
        let e = check(&[text("alice"), text("zeb\0ra")]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        assert!(!e.to_string().contains("zeb"));
    }

    #[test]
    fn line_breaks_and_tabs_are_one_key_press() {
        assert_eq!((as_key('\n'), as_key('\t')), (Some(Key::Return), Some(Key::Tab)));
        for c in ['a', ' ', 'ä', '🔑'] {
            assert_eq!(as_key(c), None);
        }
    }
}
