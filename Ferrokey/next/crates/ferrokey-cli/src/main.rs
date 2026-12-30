//! `ferrokey.exe`: the command line. It never opens the vault itself, but asks the tray program.

mod client;
mod prompt;

use std::io::{self, Write};
use std::panic::{self, AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use ferrokey_core::edit::Fields;
use ferrokey_core::entry::{DEFAULT_SEQUENCE, MatchRule};
use ferrokey_core::sequence::{self, Action};
use ferrokey_core::site::without_password;
use ferrokey_core::vault::MIN_PASSWORD;
use ferrokey_core::window::{WindowInfo, check_rule};
use ferrokey_core::{password, totp};
use ferrokey_os::{typing, window};
use ferrokey_service::proto::{Reply, Request, Summary};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::client::{Client, resolve, short};
use crate::prompt::Prompt;

#[derive(Parser)]
#[command(name = "ferrokey", version, about = "Local password manager with auto-type")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create a new empty vault
    Init,
    /// Import passwords from another manager
    Import {
        #[command(subcommand)]
        from: ImportFrom,
    },
    /// List entries (optionally filtered)
    List { query: Option<String> },
    /// Show one entry
    Show {
        entry: String,
        /// Also print the password, current TOTP code, notes and whole links
        #[arg(long)]
        reveal: bool,
    },
    /// Add an entry
    Add {
        title: String,
        #[arg(short, long, default_value = "")]
        username: String,
        #[arg(long, default_value = "")]
        email: String,
        #[arg(long)]
        url: Vec<String>,
        /// Generate a random password of this length instead of asking for one
        #[arg(short, long)]
        generate: Option<usize>,
    },
    /// Remove an entry
    Rm { entry: String },
    /// Generate a random password
    Gen {
        #[arg(default_value_t = 24)]
        length: usize,
        /// Letters and digits only (for sites that reject symbols)
        #[arg(long)]
        no_symbols: bool,
    },
    /// Link entries to programs/windows
    Rule {
        #[command(subcommand)]
        action: RuleCmd,
    },
    /// Set a custom auto-type sequence, e.g. "{USERNAME}{ENTER}{DELAY 800}{PASSWORD}{ENTER}"
    Seq {
        entry: String,
        /// Omit to reset to the default {USERNAME}{TAB}{PASSWORD}{ENTER}
        sequence: Option<String>,
    },
    /// Show which entries would match a window (for testing rules)
    Match {
        #[arg(long, default_value = "")]
        exe: String,
        #[arg(long, default_value = "")]
        title: String,
    },
    /// Print the exe and title of the window you focus within N seconds
    Probe {
        #[arg(default_value_t = 3)]
        seconds: u64,
    },
    /// Type an entry into whatever window is focused after a countdown
    Type {
        entry: String,
        #[arg(long, default_value_t = 3)]
        delay: u64,
    },
    /// Change the master password
    Passwd,
}

#[derive(Subcommand)]
enum ImportFrom {
    /// Proton Pass export: unencrypted .zip, data.json, or .csv
    Protonpass {
        file: PathBuf,
        /// Also import items from Proton Pass's trash
        #[arg(long)]
        include_trash: bool,
    },
}

#[derive(Subcommand)]
enum RuleCmd {
    /// Add a rule. With both --exe and --title, both must match.
    Add {
        entry: String,
        /// e.g. Discord.exe, RobloxPlayerBeta.exe, or a full path
        #[arg(long)]
        exe: Option<String>,
        /// Text the window title contains, or "re:<regex>"
        #[arg(long)]
        title: Option<String>,
    },
    /// List rules of one entry, or all linked entries
    List { entry: Option<String> },
    /// Remove rule number N (from `rule list`)
    Rm { entry: String, number: usize },
}

/// `println!` would panic when nobody reads the output any more.
macro_rules! say {
    ($($text:tt)*) => {
        writeln!(io::stdout(), $($text)*).context(NO_OUTPUT)?
    };
}

const NO_OUTPUT: &str = "the output can't be written";

/// Say what a change did. It's saved by now, so output that can't be written mustn't make it look like it wasn't.
fn saved(report: impl FnOnce() -> Result<()>) -> Result<()> {
    if report().is_err() {
        let _ = writeln!(io::stderr(), "saved, but {NO_OUTPUT}");
    }
    Ok(())
}

/// Print a line that holds a secret. In one piece, because std passes a whole line straight on, but would gather
/// parts in a buffer nobody wipes.
fn say_secret(label: &str, secret: &str) -> Result<()> {
    let mut line = Zeroizing::new(String::with_capacity(label.len() + secret.len() + 1));
    line.push_str(label);
    line.push_str(secret);
    line.push('\n');
    io::stdout().write_all(line.as_bytes()).context(NO_OUTPUT)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // What a panic says could quote a secret.
    panic::set_hook(Box::new(|_| {}));
    let error = match catch_unwind(AssertUnwindSafe(|| run(cli.cmd))) {
        Ok(Ok(())) => return ExitCode::SUCCESS,
        Ok(Err(e)) => format!("{e:#}"),
        Err(_) => {
            "something went wrong inside ferrokey; if you were changing something, check whether it was saved".into()
        }
    };
    let _ = writeln!(io::stderr(), "error: {error}");
    ExitCode::FAILURE
}

fn run(cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Init => init(),
        Cmd::Import { from: ImportFrom::Protonpass { file, include_trash } } => import(file, include_trash),
        Cmd::List { query } => list(query.unwrap_or_default()),
        Cmd::Show { entry, reveal } => show(&entry, reveal),
        Cmd::Add { title, username, email, url, generate } => {
            add(Fields { title, username, email, urls: url, ..Default::default() }, generate)
        }
        Cmd::Rm { entry } => {
            let mut v = Vault::open()?;
            let login = v.find(&entry)?;
            v.change(Request::Delete { id: login.id })?;
            saved(|| {
                say!("Removed \"{}\".", login.title);
                Ok(())
            })
        }
        Cmd::Gen { length, no_symbols } => say_secret("", &Zeroizing::new(password::generate(length, !no_symbols)?)),
        Cmd::Rule { action: RuleCmd::Add { entry, exe, title } } => add_rule(&entry, exe, title),
        Cmd::Rule { action: RuleCmd::List { entry } } => list_rules(entry.as_deref()),
        Cmd::Rule { action: RuleCmd::Rm { entry, number } } => remove_rule(&entry, number),
        Cmd::Seq { entry, sequence } => set_sequence(&entry, sequence),
        Cmd::Match { exe, title } => matches(exe, title),
        Cmd::Probe { seconds } => probe(seconds),
        Cmd::Type { entry, delay } => type_login(&entry, delay),
        Cmd::Passwd => {
            let mut v = Vault::open()?;
            let new = new_password(&mut v.prompt)?;
            v.change(Request::ChangePassword { new })?;
            saved(|| {
                say!("Master password changed.");
                Ok(())
            })
        }
    }
}

/// The vault, once the master password was given.
struct Vault {
    client: Client,
    prompt: Prompt,
}

impl Vault {
    fn open() -> Result<Self> {
        let mut client = Client::connect()?;
        let Reply::Status { exists, locked, vault, backup } = client.ask(Request::Status)? else {
            return unexpected();
        };
        if !exists {
            bail!(no_vault(&vault, backup.as_deref(), locked));
        }
        let mut prompt = Prompt::default();
        let password = prompt.password("Master password: ")?;
        client.ask(Request::Auth { password })?;
        Ok(Self { client, prompt })
    }

    fn list(&mut self, query: String) -> Result<Vec<Summary>> {
        match self.client.ask(Request::List { query })? {
            Reply::List(all) => Ok(all),
            _ => unexpected(),
        }
    }

    fn find(&mut self, entry: &str) -> Result<Summary> {
        resolve(&self.list(String::new())?, entry).cloned()
    }

    fn get(&mut self, id: Uuid) -> Result<Fields> {
        match self.client.ask(Request::Get { id })? {
            Reply::Login { fields, .. } => Ok(fields),
            _ => unexpected(),
        }
    }

    /// Ask for something that changes the vault, and pass on what the user should know about it.
    fn change(&mut self, r: Request) -> Result<Reply> {
        let reply = self.client.ask(r)?;
        if let Reply::Warning(text) = &reply {
            // Not on standard output, which may be closed: this mustn't get lost, or make the change look failed.
            let _ = writeln!(io::stderr(), "Warning: {text}.");
        }
        Ok(reply)
    }

    /// Save an edit. Only what differs is written.
    fn edit(&mut self, id: Uuid, before: Fields, after: Fields) -> Result<()> {
        self.change(Request::Put { id, before: Some(before), after })?;
        Ok(())
    }
}

fn unexpected<T>() -> Result<T> {
    bail!("Ferrokey gave an unexpected answer; are its programs from the same version?")
}

/// Why there's no point in asking for a password.
fn no_vault(vault: &Path, backup: Option<&Path>, locked: bool) -> String {
    let (at, name) = (vault.display(), vault.file_name().unwrap_or_default().display());
    match backup {
        // An older vault in its place would replace what's in memory, which may be the last copy.
        _ if !locked => format!(
            "the vault file {at} is gone. Put the original back if you can (for example from the Recycle Bin), and \
             don't lock or quit Ferrokey before that: it still has your logins open."
        ),
        Some(backup) => format!(
            "the vault file is gone, but there's a backup at {}. Put the original vault back if you can (for example \
             from the Recycle Bin), or rename the backup to {name}. It may lack your latest change.",
            backup.display()
        ),
        None => format!(
            "there's no vault at {at}. If you had one, put it back there. To start a new, empty one, run `ferrokey \
             init`."
        ),
    }
}

fn new_password(prompt: &mut Prompt) -> Result<Zeroizing<String>> {
    let a = prompt.password("New master password: ")?;
    if a.chars().count() < MIN_PASSWORD {
        bail!("use at least {MIN_PASSWORD} characters (a few random words works well)");
    }
    let b = prompt.password("Repeat it: ")?;
    if *a != *b {
        bail!("passwords don't match");
    }
    Ok(a)
}

fn init() -> Result<()> {
    let mut client = Client::connect()?;
    let Reply::Status { exists, locked, vault, backup } = client.ask(Request::Status)? else { return unexpected() };
    if exists {
        bail!("a vault already exists at {}", vault.display());
    }
    if backup.is_some() || !locked {
        bail!(no_vault(&vault, backup.as_deref(), locked));
    }
    let password = new_password(&mut Prompt::default())?;
    client.ask(Request::Create { password })?;
    saved(|| {
        say!("Created vault at {}", vault.display());
        say!("There is no way to recover it if you forget the master password.");
        Ok(())
    })
}

fn import(file: PathBuf, include_trash: bool) -> Result<()> {
    // The tray's current folder isn't this one's.
    let path = std::path::absolute(&file).with_context(|| file.display().to_string())?;
    path.metadata().with_context(|| file.display().to_string())?;
    let mut v = Vault::open()?;
    let reply = v.change(Request::Import { file: path, include_trash })?;
    let Reply::Imported { found, added, updated, unchanged, kept, skipped_trashed, skipped_other } = reply else {
        return unexpected();
    };
    saved(|| {
        say!("Proton Pass: {found} logins -> {added} added, {updated} updated, {unchanged} unchanged, {kept} kept.");
        if kept > 0 {
            say!("Kept: the export had something else for {kept} of them, but what's in Ferrokey stayed.");
        }
        if skipped_trashed > 0 {
            say!("Skipped {skipped_trashed} trashed items (use --include-trash to keep them).");
        }
        for (kind, n) in &skipped_other {
            say!("Skipped {n} non-login item(s) of type '{kind}'.");
        }
        say!(
            "\nThe export file holds all your passwords in plain text: delete {} now (and empty the Recycle Bin).",
            file.display()
        );
        Ok(())
    })
}

fn list(query: String) -> Result<()> {
    let all = Vault::open()?.list(query)?;
    for s in &all {
        let group = if s.group.is_empty() { String::new() } else { format!("  [{}]", s.group) };
        let linked = if s.rules.is_empty() { "" } else { "  (linked)" };
        say!("{}  {:<28} {}{}{}", short(s.id), s.title, s.login_name, group, linked);
    }
    say!("{} entries", all.len());
    Ok(())
}

fn show(entry: &str, reveal: bool) -> Result<()> {
    let mut v = Vault::open()?;
    let id = v.find(entry)?.id;
    let e = v.get(id)?;
    say!("Title:    {}", e.title);
    say!("ID:       {id}");
    say!("Username: {}", e.username);
    say!("Email:    {}", e.email);
    say_secret("Password: ", if reveal { &e.password } else { "******** (use --reveal)" })?;
    if !e.totp.is_empty() {
        match (reveal, totp::code_at(&e.totp, unix_now()).map(Zeroizing::new)) {
            (true, Ok(code)) => say_secret("TOTP:     ", &code)?,
            (true, Err(err)) => say!("TOTP:     error: {err}"),
            (false, _) => say!("TOTP:     set"),
        }
    }
    for u in &e.urls {
        let shown = if reveal { u.clone() } else { without_password(u) };
        // Nothing is left of a link that can't be told apart from the name and password in it.
        let hidden = shown.is_empty() && !u.is_empty();
        say!("URL:      {}", if hidden { "hidden (use --reveal)" } else { &shown });
    }
    if !e.group.is_empty() {
        say!("Group:    {}", e.group);
    }
    say!("Sequence: {}", e.sequence.as_deref().unwrap_or(DEFAULT_SEQUENCE));
    for (i, r) in e.rules.iter().enumerate() {
        say!("Rule {}:   {r}", i + 1);
    }
    if !e.notes.is_empty() {
        if reveal {
            say_secret("Notes:\n", &e.notes)?;
        } else {
            say!("Notes: hidden (use --reveal)");
        }
    }
    Ok(())
}

fn add(mut login: Fields, generate: Option<usize>) -> Result<()> {
    let mut v = Vault::open()?;
    login.password = match generate {
        Some(n) => Zeroizing::new(password::generate(n, true)?),
        None => v.prompt.password("Password for this entry: ")?,
    };
    let (id, title) = (Uuid::new_v4(), login.title.clone());
    v.change(Request::Put { id, before: None, after: login })?;
    saved(|| {
        say!("Added {}  {title}", short(id));
        Ok(())
    })
}

fn add_rule(entry: &str, exe: Option<String>, title: Option<String>) -> Result<()> {
    if exe.is_none() && title.is_none() {
        bail!("give --exe, --title, or both");
    }
    let rule = MatchRule { exe, title, ..Default::default() };
    check_rule(&rule)?;
    let mut v = Vault::open()?;
    let login = v.find(entry)?;
    let before = v.get(login.id)?;
    let mut after = before.clone();
    let shown = rule.to_string();
    after.rules.push(rule);
    v.edit(login.id, before, after)?;
    saved(|| {
        say!("Linked \"{}\" to {shown}", login.title);
        Ok(())
    })
}

fn list_rules(entry: Option<&str>) -> Result<()> {
    let mut v = Vault::open()?;
    let Some(entry) = entry else {
        for s in v.list(String::new())?.iter().filter(|s| !s.rules.is_empty()) {
            let rules: Vec<String> = s.rules.iter().map(|r| r.to_string()).collect();
            say!("{}  {:<24} {}", short(s.id), s.title, rules.join("  |  "));
        }
        return Ok(());
    };
    let login = v.find(entry)?;
    if login.rules.is_empty() {
        say!("\"{}\" has no rules (it can still match browser tabs by URL).", login.title);
    }
    for (n, r) in login.rules.iter().enumerate() {
        say!("{}) {r}", n + 1);
    }
    Ok(())
}

fn remove_rule(entry: &str, number: usize) -> Result<()> {
    let mut v = Vault::open()?;
    let login = v.find(entry)?;
    let before = v.get(login.id)?;
    if number == 0 || number > before.rules.len() {
        bail!("no rule {number}; see `ferrokey rule list {entry}`");
    }
    let mut after = before.clone();
    let removed = after.rules.remove(number - 1);
    v.edit(login.id, before, after)?;
    saved(|| {
        say!("Removed rule: {removed}");
        Ok(())
    })
}

fn set_sequence(entry: &str, sequence: Option<String>) -> Result<()> {
    if let Some(s) = &sequence {
        sequence::parse(s)?;
    }
    let mut v = Vault::open()?;
    let login = v.find(entry)?;
    let before = v.get(login.id)?;
    let after = Fields { sequence: sequence.clone(), ..before.clone() };
    v.edit(login.id, before, after)?;
    let shown = sequence.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(DEFAULT_SEQUENCE);
    saved(|| {
        say!("Sequence for \"{}\": {shown}", login.title);
        Ok(())
    })
}

fn matches(exe_path: String, title: String) -> Result<()> {
    let mut v = Vault::open()?;
    let Reply::Matches { list, winner } = v.client.ask(Request::MatchWindow { exe_path, title })? else {
        return unexpected();
    };
    if list.is_empty() {
        say!("Nothing matches.");
        return Ok(());
    }
    let all = v.list(String::new())?;
    let title = |id| all.iter().find(|s| s.id == id).map_or("", |s| &s.title);
    for (id, score, explicit) in list {
        let how = if explicit { "rule" } else { "guess" };
        say!("score {score:>3} ({how})  {}  {}", short(id), title(id));
    }
    match winner {
        Some(id) => say!("-> would type \"{}\" right away", title(id)),
        None => say!("-> would ask you to pick"),
    }
    Ok(())
}

fn probe(seconds: u64) -> Result<()> {
    say!("Focus the window you want to link... ({seconds}s)");
    thread::sleep(Duration::from_secs(seconds));
    let w = window::active_window()?;
    let w = WindowInfo { title: w.title, exe_path: w.exe_path };
    say!("Title: {}", w.title);
    say!("Exe:   {}", w.exe_name());
    say!("Path:  {}", w.exe_path);
    say!("\nLink it with: ferrokey rule add <entry> --exe \"{}\"", w.exe_name());
    Ok(())
}

fn type_login(entry: &str, delay: u64) -> Result<()> {
    let mut v = Vault::open()?;
    let login = v.find(entry)?;
    let fields = v.get(login.id)?;
    // Hang up, so the vault isn't kept open meanwhile.
    drop(v);
    let actions = plan(login.id, &fields, unix_now(), delay)?;
    say!("Typing \"{}\" in {delay}s: focus the login field now.", login.title);
    type_after(
        Duration::from_secs(delay),
        &actions,
        thread::sleep,
        || window::wait_modifiers_released(Duration::from_secs(3)),
        |actions| typing::execute(actions, Duration::from_millis(20)),
    )
}

/// What to type `delay` seconds from now. A 2FA code has to be good by then.
fn plan(id: Uuid, fields: &Fields, now: i64, delay: u64) -> Result<Vec<Action>> {
    let then = now.saturating_add(i64::try_from(delay).unwrap_or(i64::MAX));
    Ok(sequence::plan(&fields.to_entry(id, now), then)?)
}

fn type_after(
    delay: Duration,
    actions: &[Action],
    wait: impl FnOnce(Duration),
    keys_released: impl FnOnce() -> bool,
    execute: impl FnOnce(&[Action]) -> io::Result<()>,
) -> Result<()> {
    wait(delay);
    if !keys_released() {
        bail!("Ctrl, Alt, Shift or the Windows key is still held down, so nothing was typed");
    }
    Ok(execute(actions)?)
}

fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Nothing is really typed here: that would go to the user's windows.
#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use clap::CommandFactory;

    use super::*;

    fn typed(actions: &[Action]) -> String {
        let one = |a: &Action| match a {
            Action::Type(t) => t.to_string(),
            other => format!("<{other:?}>"),
        };
        actions.iter().map(one).collect()
    }

    #[test]
    fn a_login_is_planned_with_its_own_sequence() {
        let mut f =
            Fields {
                email: "al@example.com".into(), password: Zeroizing::new(" pä 🔑".into()), ..Default::default()
            };
        let plan_at = |f: &Fields, now, delay| plan(Uuid::nil(), f, now, delay).map(|a| typed(&a));
        assert_eq!(plan_at(&f, 0, 3).unwrap(), "al@example.com<Key(Tab)> pä 🔑<Key(Enter)>");
        f.sequence = Some("{TOTP}".into());
        assert!(plan_at(&f, 0, 0).is_err(), "nothing to make a code from");
        // RFC 6238: this is the code for second 59.
        f.totp = Zeroizing::new("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ".into());
        assert_eq!(plan_at(&f, 59, 0).unwrap(), "287082");
        assert_eq!(plan_at(&f, 20, 39).unwrap(), "287082");
        assert_ne!(plan_at(&f, 59, 3).unwrap(), "287082");
    }

    #[test]
    fn typing_waits_for_the_countdown_and_the_keys() {
        let order = RefCell::new(Vec::new());
        let note = |what: String| order.borrow_mut().push(what);
        let go = |released| {
            type_after(
                Duration::from_secs(7),
                &[Action::Delay(5)],
                |d| note(format!("wait {}", d.as_secs())),
                || {
                    note("keys".into());
                    released
                },
                |a| {
                    note(format!("type {a:?}"));
                    Ok(())
                },
            )
        };
        go(true).unwrap();
        assert_eq!(order.take(), ["wait 7", "keys", "type [Delay(5)]"]);
        assert!(go(false).unwrap_err().to_string().contains("nothing was typed"));
        assert_eq!(order.take(), ["wait 7", "keys"]);
    }

    #[test]
    fn a_vault_gone_while_the_tray_has_it_open_is_not_given_up() {
        let vault = Path::new(r"C:\x\mine.fkv");
        for backup in [None, Some(Path::new(r"C:\x\mine.bak"))] {
            let m = no_vault(vault, backup, false);
            assert!(m.contains("mine.fkv is gone") && m.contains("don't lock or quit"), "{m}");
            assert!(!m.contains("init") && !m.contains("rename"), "{m}");
            // Locked, there's nothing to lose by it.
            let m = no_vault(vault, backup, true);
            assert!(!m.contains("don't lock"), "{m}");
            assert!(
                m.contains(if backup.is_some() { "rename the backup to mine.fkv" } else { "ferrokey init" }),
                "{m}"
            );
        }
    }

    #[test]
    fn the_arguments_make_sense_to_clap() {
        Cli::command().debug_assert();
    }
}
