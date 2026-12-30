//! Asking for passwords. On a console each character shows as `*`, so you can see your typing registers.

use std::fs::File;
use std::io::{self, IsTerminal, Write};
use std::os::windows::io::AsHandle;

use anyhow::{Context, Result, bail};
use ferrokey_os::console::HiddenInput;
use ferrokey_service::proto::{Reader, read_line};
use zeroize::Zeroizing;

/// Keep one for the whole run: it may already have read what the next question gets.
#[derive(Default)]
pub struct Prompt {
    /// Input that isn't a console. Not `io::stdin()`, which keeps unwiped copies.
    piped: Option<Reader<File>>,
}

impl Prompt {
    /// Only the line ending is taken off: spaces can belong to a password.
    pub fn password(&mut self, question: &str) -> Result<Zeroizing<String>> {
        show(question);
        if let Some(mut keys) = HiddenInput::start().context("the console can't be used")? {
            let typed = typed(|| keys.next_unit(), show);
            show("\n");
            return typed;
        }
        // Some terminals, like Git Bash's, look like a file from here.
        let terminal = io::stdin().is_terminal();
        if terminal {
            show("(input will be visible) ");
        }
        let first = self.piped.is_none();
        if first {
            let input = io::stdin().as_handle().try_clone_to_owned().context("there's no input to read")?;
            self.piped = Some(Reader::new(File::from(input)));
        }
        let line = self.piped.as_mut().map(|input| read_line(input, usize::MAX));
        if !terminal {
            show("\n");
        }
        let Some(line) = line.transpose().context("the input can't be read")?.flatten() else {
            bail!("the input ended before a password was given");
        };
        // The error would hold the password.
        let Ok(text) = std::str::from_utf8(&line) else { bail!("the password isn't UTF-8 text") };
        // Some programs put a byte order mark in front of what they pipe.
        let mark = if first && !terminal { "\u{feff}" } else { "" };
        Ok(Zeroizing::new(text.strip_prefix(mark).unwrap_or(text).trim_end_matches('\r').to_string()))
    }
}

/// Not on standard output, which may be going to a file or another program.
fn show(text: &str) {
    let _ = io::stderr().write_all(text.as_bytes());
}

/// Read what's typed up to Enter. `next` gives UTF-16.
fn typed(mut next: impl FnMut() -> io::Result<u16>, mut show: impl FnMut(&str)) -> Result<Zeroizing<String>> {
    let mut pw = Zeroizing::new(String::with_capacity(256));
    // An emoji comes in two halves.
    let mut half = None;
    loop {
        let unit = next().context("the console can't be read")?;
        if (0xD800..0xDC00).contains(&unit) {
            half = Some(unit);
            continue;
        }
        let Some(Ok(c)) = char::decode_utf16(half.take().into_iter().chain([unit])).last() else { continue };
        match c {
            '\r' | '\n' => return Ok(pw),
            '\x03' => bail!("cancelled"),
            // Backspace, and with Ctrl.
            '\x08' | '\x7f' => {
                if pw.pop().is_some() {
                    show("\x08 \x08");
                }
            }
            // Esc clears what was typed so far.
            '\x1b' => {
                pw.chars().for_each(|_| show("\x08 \x08"));
                pw.clear();
            }
            c if c.is_control() => {}
            c => {
                if pw.len() + c.len_utf8() > pw.capacity() {
                    // By hand, so the old buffer is wiped.
                    let mut bigger = Zeroizing::new(String::with_capacity(pw.capacity() * 2));
                    bigger.push_str(&pw);
                    pw = bigger;
                }
                pw.push(c);
                show("*");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The password and what the user sees, after typing `keys`.
    fn after(keys: &[u16]) -> (Result<Zeroizing<String>>, String) {
        let (mut keys, mut shown) = (keys.iter().copied(), String::new());
        let pw = typed(|| keys.next().ok_or(io::ErrorKind::UnexpectedEof.into()), |s| shown.push_str(s));
        (pw, shown)
    }

    fn after_text(keys: &str) -> (String, String) {
        let (pw, shown) = after(&keys.encode_utf16().collect::<Vec<_>>());
        (pw.unwrap().to_string(), shown)
    }

    #[test]
    fn every_character_shows_as_a_star() {
        assert_eq!(after_text(" pä€ 🔑 \rnext"), (" pä€ 🔑 ".into(), "*".repeat(7)));
        assert_eq!(after_text("\n"), ("".into(), "".into()));
        let long = "🔑ä".repeat(2000);
        assert_eq!(after_text(&format!("{long}\r")).0, long);
    }

    #[test]
    fn mistakes_can_be_taken_back() {
        assert_eq!(after_text("ab🔑\x08\x7fc\r"), ("ac".into(), "***\x08 \x08\x08 \x08*".into()));
        assert_eq!(after_text("\x08ab\x1bc\r"), ("c".into(), "**\x08 \x08\x08 \x08*".into()));
        // Tab and Ctrl with a letter aren't part of a password.
        assert_eq!(after_text("a\t\x01\x16b\r").0, "ab");
        assert_eq!(after(&[97, 3]).0.unwrap_err().to_string(), "cancelled");
        assert!(after(&[97]).0.is_err());
    }

    #[test]
    fn half_an_emoji_is_left_out() {
        assert_eq!(*after(&[0xD83D, 97, 0xDD11, 98, 13]).0.unwrap(), "ab");
    }
}
