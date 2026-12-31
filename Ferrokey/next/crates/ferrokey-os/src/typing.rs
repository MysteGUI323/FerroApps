//! Typing into whatever window has the focus. The clipboard is never used.

use std::thread::sleep;
use std::time::Duration;
use std::{fmt, io, iter};

use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use ferrokey_core::sequence::{Action, KeyName};

/// Some login forms (and games) drop faster input.
const PER_CHARACTER: Duration = Duration::from_millis(4);

/// Select everything in the field, then delete it. The A key goes by its code (0x41), because layouts without
/// that letter, like Russian and Greek, would type into the old text instead.
const CLEAR_FIELD: [(Key, Direction); 4] = [
    (Key::Control, Direction::Press),
    (Key::Other(0x41), Direction::Click),
    (Key::Control, Direction::Release),
    (Key::Backspace, Direction::Click),
];

/// Text is sent as Unicode characters, so it works with any keyboard layout.
///
/// enigo writes every character it types to the `log` crate at debug level, passwords included, so no program that
/// uses this may have a logger at that level.
///
/// `Ok` doesn't prove the text arrived: Windows doesn't say so when it blocks typing into a window with higher rights.
pub fn execute(actions: &[Action], step_delay: Duration) -> io::Result<()> {
    check(actions)?;
    let mut enigo = Enigo::new(&Settings::default()).map_err(failed)?;
    for action in actions {
        match action {
            Action::Type(text) => {
                let mut buf = [0; 4];
                for c in characters(text) {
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
                for (key, direction) in CLEAR_FIELD {
                    enigo.key(key, direction).map_err(failed)?;
                }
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

/// What to type for `text`. Windows' line breaks have two characters but are one key press.
fn characters(text: &str) -> impl Iterator<Item = char> {
    let mut rest = text.chars().peekable();
    iter::from_fn(move || match (rest.next(), rest.peek()) {
        (Some('\r'), Some('\n')) => rest.next(),
        (c, _) => c,
    })
}

/// Characters that are keys. As text, enigo would press the key and send the character as well.
fn as_key(c: char) -> Option<Key> {
    match c {
        '\n' | '\r' => Some(Key::Return),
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
        assert_eq!((as_key('\n'), as_key('\r'), as_key('\t')), (Some(Key::Return), Some(Key::Return), Some(Key::Tab)));
        for c in ['a', ' ', 'ä', '🔑'] {
            assert_eq!(as_key(c), None);
        }
        // Pressing Return twice could send a form twice.
        assert_eq!(characters("a\r\nb\rc\nd\r").collect::<String>(), "a\nb\rc\nd\r");
        assert_eq!(characters("\r\r\n\n").collect::<String>(), "\r\n\n");
        assert_eq!(characters("pä 🔑\t").collect::<String>(), "pä 🔑\t");
    }

    /// By its place on the keyboard: a Russian or Greek layout has no letter `a` to look up.
    #[test]
    fn a_field_is_cleared_on_any_layout() {
        let a = Key::Other(0x41);
        let expected = [
            (Key::Control, Direction::Press),
            (a, Direction::Click),
            (Key::Control, Direction::Release),
            (Key::Backspace, Direction::Click),
        ];
        assert_eq!(CLEAR_FIELD, expected);
    }
}
