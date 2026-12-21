//! Auto-type sequence parser.
//!
//! Placeholders: {USERNAME} {EMAIL} {PASSWORD} {TOTP} {TITLE} {URL}
//! Keys:         {TAB} {ENTER} {SPACE} {BACKSPACE} {ESC} {CLEARFIELD}
//! Timing:       {DELAY 250}   (milliseconds)
//! Literal braces: {LEFTBRACE} {RIGHTBRACE}
//! Anything outside braces is typed as-is.

use anyhow::{Result, bail};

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

#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    Text(String),
    Field(Field),
    Key(KeyName),
    /// Select all + delete, to clear a pre-filled field.
    ClearField,
    Delay(u64),
}

pub fn parse(seq: &str) -> Result<Vec<Token>> {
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
                None => bail!("unclosed '{{' in sequence: {seq}"),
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
                        _ => bail!("bad delay '{{{name}}}' (use e.g. {{DELAY 250}}, max 10000)"),
                    }
                } else {
                    bail!("unknown placeholder '{{{name}}}'");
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

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}
