//! Password prompt that shows `*` for each character, so you can see your typing registers.

use std::io::{self, BufRead, IsTerminal, Write};

use anyhow::{Result, bail};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal;
use zeroize::Zeroizing;

pub fn password(prompt: &str) -> Result<Zeroizing<String>> {
    print!("{prompt}");
    io::stdout().flush()?;

    // Not a real console (input piped in, or some terminals like Git Bash's mintty):
    // fall back to a normal visible line read instead of hanging.
    if !io::stdin().is_terminal() || terminal::enable_raw_mode().is_err() {
        if io::stdin().is_terminal() {
            print!("(input will be visible) ");
            io::stdout().flush()?;
        }
        let mut line = Zeroizing::new(String::new());
        io::stdin().lock().read_line(&mut line)?;
        let trimmed = Zeroizing::new(line.trim_end_matches(['\r', '\n']).to_string());
        return Ok(trimmed);
    }

    let result = read_masked();
    let _ = terminal::disable_raw_mode();
    println!();
    result
}

fn read_masked() -> Result<Zeroizing<String>> {
    let mut pw = Zeroizing::new(String::new());
    loop {
        let Event::Key(key) = event::read()? else { continue };
        // Windows reports both press and release; only count presses.
        if key.kind == KeyEventKind::Release {
            continue;
        }
        match key.code {
            KeyCode::Enter | KeyCode::Char('\n' | '\r') => return Ok(pw),
            KeyCode::Char('j' | 'm') if key.modifiers.contains(KeyModifiers::CONTROL) => return Ok(pw),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                let _ = terminal::disable_raw_mode();
                bail!("cancelled");
            }
            KeyCode::Backspace => {
                if pw.pop().is_some() {
                    print!("\x08 \x08");
                }
            }
            KeyCode::Esc => {
                // Clear what was typed so far.
                for _ in 0..pw.chars().count() {
                    print!("\x08 \x08");
                }
                pw.clear();
            }
            // Ignore other Ctrl/Alt shortcuts instead of putting them in the password.
            KeyCode::Char(_) if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {}
            KeyCode::Char(c) => {
                pw.push(c);
                print!("*");
            }
            _ => {}
        }
        io::stdout().flush()?;
    }
}
