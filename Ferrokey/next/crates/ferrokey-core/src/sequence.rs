//! Auto-type sequences, and turning a login plus its sequence into steps to type.
//!
//! Placeholders: {USERNAME} {EMAIL} {PASSWORD} {TOTP} {TITLE} {URL}
//! Keys:         {TAB} {ENTER} {SPACE} {BACKSPACE} {ESC} {CLEARFIELD}
//! Timing:       {DELAY 250}   (milliseconds)
//! Literal braces: {LEFTBRACE} {RIGHTBRACE}
//! Anything outside braces is typed as-is.

use std::fmt;

use zeroize::Zeroizing;

use crate::entry::Entry;
use crate::totp::{TotpError, code_at};

#[derive(Debug, Clone, PartialEq)]
pub enum Field {
    Username,
    Email,
    Password,
    Totp,
    Title,
    Url,
}

#[derive(Debug, Clone, PartialEq)]
pub enum KeyName {
    Tab,
    Enter,
    Space,
    Backspace,
    Escape,
}

#[derive(Clone, PartialEq)]
pub enum Token {
    Text(String),
    Field(Field),
    Key(KeyName),
    /// Select all + delete, to clear a pre-filled field.
    ClearField,
    Delay(u64),
}

/// The plain text may be something secret, so it isn't shown.
impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Token::Text(_) => f.write_str("Text(..)"),
            Token::Field(x) => write!(f, "Field({x:?})"),
            Token::Key(k) => write!(f, "Key({k:?})"),
            Token::ClearField => f.write_str("ClearField"),
            Token::Delay(ms) => write!(f, "Delay({ms})"),
        }
    }
}

pub enum Action {
    Type(Zeroizing<String>),
    Key(KeyName),
    ClearField,
    Delay(u64),
}

/// Never shows what would be typed.
impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Action::Type(_) => f.write_str("Type(..)"),
            Action::Key(k) => write!(f, "Key({k:?})"),
            Action::ClearField => f.write_str("ClearField"),
            Action::Delay(ms) => write!(f, "Delay({ms})"),
        }
    }
}

/// The messages don't quote the sequence: its plain text may be something secret.
/// A name in braces is kept only if it looks like a mistyped placeholder.
#[derive(Debug, PartialEq, thiserror::Error)]
pub enum SequenceError {
    #[error("unclosed '{{' in sequence")]
    Unclosed,
    #[error("bad delay{} (use e.g. {{DELAY 250}}, max 10000)", quoted(.0))]
    BadDelay(Option<String>),
    #[error("unknown placeholder{}", quoted(.0))]
    Unknown(Option<String>),
    #[error(transparent)]
    Totp(#[from] TotpError),
}

fn quoted(name: &Option<String>) -> String {
    name.as_ref().map(|n| format!(" '{{{n}}}'")).unwrap_or_default()
}

/// The name, if it's short and only letters, underscores and spaces, plus the number after DELAY.
fn showable(name: &str) -> Option<String> {
    let trimmed = name.trim_start();
    let rest = match trimmed.get(..5) {
        Some(d) if d.eq_ignore_ascii_case("DELAY") => &trimmed[5..],
        _ => "",
    };
    let digits_from = name.len() - rest.len();
    let ok = |(i, c): (usize, char)| {
        c.is_ascii_alphabetic() || c == '_' || c == ' ' || (c.is_ascii_digit() && !rest.is_empty() && i >= digits_from)
    };
    (name.len() <= 20 && name.char_indices().all(ok)).then(|| name.to_string())
}

pub fn parse(seq: &str) -> Result<Vec<Token>, SequenceError> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut chars = seq.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '{' {
            text.push(c);
            continue;
        }
        let mut name = String::new();
        loop {
            match chars.next() {
                Some('}') => break,
                Some(ch) => name.push(ch),
                None => return Err(SequenceError::Unclosed),
            }
        }
        let upper = name.trim().to_uppercase();
        let tok = match upper.as_str() {
            "USERNAME" | "USER" => Token::Field(Field::Username),
            "EMAIL" => Token::Field(Field::Email),
            "PASSWORD" | "PASS" => Token::Field(Field::Password),
            "TOTP" | "OTP" => Token::Field(Field::Totp),
            "TITLE" => Token::Field(Field::Title),
            "URL" => Token::Field(Field::Url),
            "TAB" => Token::Key(KeyName::Tab),
            "ENTER" => Token::Key(KeyName::Enter),
            "SPACE" => Token::Key(KeyName::Space),
            "BACKSPACE" | "BS" => Token::Key(KeyName::Backspace),
            "ESC" | "ESCAPE" => Token::Key(KeyName::Escape),
            "CLEARFIELD" => Token::ClearField,
            "LEFTBRACE" => {
                text.push('{');
                continue;
            }
            "RIGHTBRACE" => {
                text.push('}');
                continue;
            }
            other => {
                if let Some(ms) = other.strip_prefix("DELAY") {
                    match ms.trim().parse::<u64>() {
                        Ok(ms) if ms <= 10_000 => Token::Delay(ms),
                        _ => return Err(SequenceError::BadDelay(showable(&name))),
                    }
                } else {
                    return Err(SequenceError::Unknown(showable(&name)));
                }
            }
        };
        if !text.is_empty() {
            out.push(Token::Text(std::mem::take(&mut text)));
        }
        out.push(tok);
    }
    if !text.is_empty() {
        out.push(Token::Text(text));
    }
    Ok(out)
}

/// Fill the login's sequence in. Fails early (before anything is typed) if a
/// placeholder can't be filled, so you never get half a login typed.
pub fn plan(e: &Entry, now: i64) -> Result<Vec<Action>, SequenceError> {
    let mut out = Vec::new();
    for tok in parse(e.sequence())? {
        out.push(match tok {
            Token::Text(t) => Action::Type(Zeroizing::new(t)),
            Token::Key(k) => Action::Key(k),
            Token::ClearField => Action::ClearField,
            Token::Delay(ms) => Action::Delay(ms),
            Token::Field(f) => {
                let v = match f {
                    Field::Username => e.login_name().to_string(),
                    Field::Email => e.email.clone(),
                    Field::Password => e.password.clone(),
                    Field::Title => e.title.clone(),
                    Field::Url => e.urls.first().cloned().unwrap_or_default(),
                    Field::Totp => code_at(&e.totp, now)?,
                };
                Action::Type(Zeroizing::new(v))
            }
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::Entry;

    #[test]
    fn default_sequence() {
        let t = parse("{USERNAME}{TAB}{PASSWORD}{ENTER}").unwrap();
        assert_eq!(
            t,
            vec![
                Token::Field(Field::Username),
                Token::Key(KeyName::Tab),
                Token::Field(Field::Password),
                Token::Key(KeyName::Enter)
            ]
        );
    }

    #[test]
    fn text_delay_and_braces() {
        let t = parse("{clearfield}hi{DELAY 300}{LEFTBRACE}x{RIGHTBRACE}").unwrap();
        assert_eq!(t, vec![Token::ClearField, Token::Text("hi".into()), Token::Delay(300), Token::Text("{x}".into())]);
        assert!(parse("{NOPE}").is_err());
        assert!(parse("{TAB").is_err());
        assert!(parse("{DELAY abc}").is_err());
        assert!(parse("{DELAY 10001}").is_err());
    }

    fn typed(a: &Action) -> &str {
        match a {
            Action::Type(t) => t,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn plan_uses_email_fallback_and_fails_on_missing_totp() {
        let mut e = Entry::new("X", 0);
        e.email = "me@proton.me".into();
        e.password = "pw".into();
        let p = plan(&e, 0).unwrap();
        assert_eq!(p.len(), 4);
        assert_eq!(typed(&p[0]), "me@proton.me");
        assert!(matches!(p[1], Action::Key(KeyName::Tab)));
        assert_eq!(typed(&p[2]), "pw");
        e.sequence = Some("{TOTP}".into());
        assert!(plan(&e, 0).is_err());
    }

    #[test]
    fn plan_fills_every_placeholder() {
        let mut e = Entry::new("Title", 0);
        e.username = "u".into();
        e.email = "e".into();
        e.urls = vec!["https://a.test".into(), "https://b.test".into()];
        e.totp = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ".into();
        e.sequence = Some("{EMAIL}{TITLE}{URL}{TOTP}{CLEARFIELD}{DELAY 5}".into());
        let p = plan(&e, 59).unwrap();
        let text: Vec<&str> = p[..4].iter().map(typed).collect();
        assert_eq!(text, ["e", "Title", "https://a.test", "287082"]);
        assert!(matches!(p[4..], [Action::ClearField, Action::Delay(5)]));
    }

    #[test]
    fn nothing_secret_in_debug_or_errors() {
        let mut e = Entry::new("X", 0);
        e.password = "s3cret".into();
        assert!(!format!("{:?}", plan(&e, 0).unwrap()).contains("s3cret"));
        let err = parse("hunter2{TAB").unwrap_err();
        assert!(!err.to_string().contains("hunter2") && !format!("{err:?}").contains("hunter2"));
    }

    #[test]
    fn debug_hides_literal_text() {
        let t = parse("hunter2{TAB}").unwrap();
        assert_eq!(format!("{t:?}"), "[Text(..), Key(Tab)]");
    }

    #[test]
    fn errors_name_only_what_looks_like_a_placeholder() {
        let msg = |s: &str| {
            let e = parse(s).unwrap_err();
            (e.to_string(), format!("{e:?}"))
        };
        assert_eq!(msg("{USERNME}").0, "unknown placeholder '{USERNME}'");
        assert_eq!(msg("{user name_x}").0, "unknown placeholder '{user name_x}'");
        assert_eq!(msg("{DELAY 20000}").0, "bad delay '{DELAY 20000}' (use e.g. {DELAY 250}, max 10000)");
        assert!(msg("{abcdefghijklmnopqrst}").0.contains("abcdefghij"));
        for s in ["{hunter2}", "{p@ss}", "{abcdefghijklmnopqrstu}", "{pässword}"] {
            let (shown, debug) = msg(s);
            assert_eq!(shown, "unknown placeholder");
            assert!(!debug.contains(&s[1..4]), "{debug}");
        }
        for s in ["{DELAY s3cr-t}", "{DELAY 123456789012345}"] {
            let (shown, debug) = msg(s);
            assert_eq!(shown, "bad delay (use e.g. {DELAY 250}, max 10000)");
            assert!(!debug.contains("s3cr") && !debug.contains("12345"), "{debug}");
        }
    }
}
