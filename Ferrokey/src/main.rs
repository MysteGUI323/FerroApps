
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use zeroize::Zeroizing;

use ferrokey::entry::{Entry, MatchRule};
use ferrokey::vault::Vault;
use ferrokey::{adb, autotype, daemon, import, matcher, prompt, sequence, sync, window};

#[derive(Parser)]
#[command(name = "ferrokey", version, about = "Local password manager with auto-type")]
struct Cli {
    /// Vault file (default: %APPDATA%\ferrokey\vault.fkv). Can also be set with FERROKEY_VAULT.
    #[arg(long, global = true, env = "FERROKEY_VAULT")]
    vault: Option<PathBuf>,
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
        /// Also print the password and current TOTP code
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
    /// Print the exe and title of the window you focus within N seconds (Windows)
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
    /// Run in the background and auto-type on a global hotkey (Windows)
    Run {
        #[arg(long, default_value = "ctrl+alt+a")]
        hotkey: String,
        /// Lock the vault after this many idle minutes
        #[arg(long, default_value_t = 15)]
        lock_after: u64,
    },
    /// Change the master password
    Passwd,
    /// Sync with the phone app over USB (the desktop app does this by itself)
    Sync {
        /// Serial number from `adb devices`, when several phones are plugged in
        #[arg(long)]
        device: Option<String>,
    },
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

fn vault_path(cli: &Cli) -> Result<PathBuf> {
    if let Some(p) = &cli.vault {
        return Ok(p.clone());
    }
    ferrokey::vault::default_path()
}

fn ask_password(prompt: &str) -> Result<Zeroizing<String>> {
    prompt::password(prompt)
}

fn new_password() -> Result<Zeroizing<String>> {
    let a = ask_password("New master password: ")?;
    if a.chars().count() < 10 {
        bail!("use at least 10 characters (a few random words works well)");
    }
    let b = ask_password("Repeat it: ")?;
    if *a != *b {
        bail!("passwords don't match");
    }
    Ok(a)
}

fn open(cli: &Cli) -> Result<Vault> {
    let path = vault_path(cli)?;
    if !path.exists() {
        bail!("no vault at {} yet; run `ferrokey init` first", path.display());
    }
    let pw = ask_password("Master password: ")?;
    Vault::open(&path, &pw)
}

use ferrokey::generate_password;

fn print_entry_line(e: &Entry) {
    let group = if e.group.is_empty() { String::new() } else { format!("  [{}]", e.group) };
    let linked = if e.rules.is_empty() { "" } else { "  (linked)" };
    println!("{}  {:<28} {}{}{}", e.short_id(), e.title, e.login_name(), group, linked);
}

fn main() {
    if let Err(e) = run(Cli::parse()) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    match &cli.cmd {
        Cmd::Init => {
            let path = vault_path(&cli)?;
            if path.exists() {
                bail!("a vault already exists at {}", path.display());
            }
            let pw = new_password()?;
            Vault::create(&path, &pw)?;
            println!("Created vault at {}", path.display());
            println!("There is no way to recover it if you forget the master password.");
        }

        Cmd::Import { from: ImportFrom::Protonpass { file, include_trash } } => {
            let report = import::protonpass::import_file(file, *include_trash)?;
            let mut v = open(&cli)?;
            let found = report.entries.len();
            let stats = import::merge(&mut v.data, report.entries);
            v.save()?;
            println!("Proton Pass: {found} logins -> {} added, {} updated.", stats.added, stats.updated);
            if report.skipped_trashed > 0 {
                println!("Skipped {} trashed items (use --include-trash to keep them).", report.skipped_trashed);
            }
            for (kind, n) in &report.skipped_other {
                println!("Skipped {n} non-login item(s) of type '{kind}'.");
            }
            println!(
                "\nThe export file holds all your passwords in plain text: delete {} now (and empty the Recycle Bin).",
                file.display()
            );
        }

        Cmd::List { query } => {
            let v = open(&cli)?;
            let q = query.as_deref().unwrap_or("").to_lowercase();
            let mut items: Vec<&Entry> = v
                .data
                .entries
                .iter()
                .filter(|e| {
                    q.is_empty()
                        || e.title.to_lowercase().contains(&q)
                        || e.login_name().to_lowercase().contains(&q)
                        || e.group.to_lowercase().contains(&q)
                        || e.urls.iter().any(|u| u.to_lowercase().contains(&q))
                })
                .collect();
            items.sort_by_key(|e| e.title.to_lowercase());
            for e in &items {
                print_entry_line(e);
            }
            println!("{} entries", items.len());
        }

        Cmd::Show { entry, reveal } => {
            let v = open(&cli)?;
            let e = &v.data.entries[v.find(entry)?];
            println!("Title:    {}", e.title);
            println!("ID:       {}", e.id);
            println!("Username: {}", e.username);
            println!("Email:    {}", e.email);
            println!("Password: {}", if *reveal { e.password.clone() } else { "******** (use --reveal)".into() });
            if !e.totp.is_empty() {
                match (*reveal, autotype::totp_code(&e.totp)) {
                    (true, Ok(code)) => println!("TOTP:     {code}"),
                    (true, Err(err)) => println!("TOTP:     error: {err}"),
                    (false, _) => println!("TOTP:     set"),
                }
            }
            for u in &e.urls {
                println!("URL:      {u}");
            }
            if !e.group.is_empty() {
                println!("Group:    {}", e.group);
            }
            println!("Sequence: {}", e.sequence());
            for (i, r) in e.rules.iter().enumerate() {
                println!("Rule {}:   {r}", i + 1);
            }
            if !e.notes.is_empty() {
                println!("Notes:\n{}", e.notes);
            }
        }

        Cmd::Add { title, username, email, url, generate } => {
            let mut v = open(&cli)?;
            let mut e = Entry::new(title.clone());
            e.username = username.clone();
            e.email = email.clone();
            e.urls = url.clone();
            e.password = match generate {
                Some(n) => generate_password(*n, true)?,
                None => ask_password("Password for this entry: ")?.to_string(),
            };
            let short = e.short_id();
            v.data.entries.push(e);
            v.save()?;
            println!("Added {short}  {title}");
        }

        Cmd::Rm { entry } => {
            let mut v = open(&cli)?;
            let i = v.find(entry)?;
            let title = v.data.entries[i].title.clone();
            let id = v.data.entries[i].id;
            v.data.remove(id);
            v.save()?;
            println!("Removed \"{title}\".");
        }

        Cmd::Gen { length, no_symbols } => println!("{}", generate_password(*length, !no_symbols)?),

        Cmd::Rule { action } => {
            let mut v = open(&cli)?;
            match action {
                RuleCmd::Add { entry, exe, title } => {
                    if exe.is_none() && title.is_none() {
                        bail!("give --exe, --title, or both");
                    }
                    if let Some(t) = title.as_deref().and_then(|t| t.strip_prefix("re:")) {
                        regex::Regex::new(t).context("invalid regex")?;
                    }
                    let i = v.find(entry)?;
                    let rule = MatchRule { exe: exe.clone(), title: title.clone() };
                    println!("Linked \"{}\" to {rule}", v.data.entries[i].title);
                    v.data.entries[i].rules.push(rule);
                    v.save()?;
                }
                RuleCmd::List { entry: Some(entry) } => {
                    let e = &v.data.entries[v.find(entry)?];
                    if e.rules.is_empty() {
                        println!("\"{}\" has no rules (it can still match browser tabs by URL).", e.title);
                    }
                    for (n, r) in e.rules.iter().enumerate() {
                        println!("{}) {r}", n + 1);
                    }
                }
                RuleCmd::List { entry: None } => {
                    for e in v.data.entries.iter().filter(|e| !e.rules.is_empty()) {
                        let rules: Vec<String> = e.rules.iter().map(|r| r.to_string()).collect();
                        println!("{}  {:<24} {}", e.short_id(), e.title, rules.join("  |  "));
                    }
                }
                RuleCmd::Rm { entry, number } => {
                    let i = v.find(entry)?;
                    let rules = &mut v.data.entries[i].rules;
                    if *number == 0 || *number > rules.len() {
                        bail!("no rule {number}; see `ferrokey rule list {entry}`");
                    }
                    let r = rules.remove(number - 1);
                    v.save()?;
                    println!("Removed rule: {r}");
                }
            }
        }

        Cmd::Seq { entry, sequence } => {
            if let Some(s) = sequence {
                sequence::parse(s)?; // validate before saving
            }
            let mut v = open(&cli)?;
            let i = v.find(entry)?;
            v.data.entries[i].sequence = sequence.clone();
            println!("Sequence for \"{}\": {}", v.data.entries[i].title, v.data.entries[i].sequence());
            v.save()?;
        }

        Cmd::Match { exe, title } => {
            let v = open(&cli)?;
            let win = matcher::WindowInfo { title: title.clone(), exe_path: exe.clone() };
            let c = matcher::find_candidates(&v.data.entries, &win);
            if c.is_empty() {
                println!("Nothing matches.");
            }
            for cand in &c {
                let e = &v.data.entries[cand.index];
                let how = if cand.explicit { "rule" } else { "guess" };
                println!("score {:>3} ({how})  {}  {}", cand.score, e.short_id(), e.title);
            }
            match matcher::clear_winner(&c) {
                Some(i) => println!("-> would type \"{}\" right away", v.data.entries[i].title),
                None if !c.is_empty() => println!("-> would ask you to pick"),
                None => {}
            }
        }

        Cmd::Probe { seconds } => {
            println!("Focus the window you want to link... ({seconds}s)");
            std::thread::sleep(Duration::from_secs(*seconds));
            let w = window::active_window()?;
            println!("Title: {}", w.info.title);
            println!("Exe:   {}", w.info.exe_name());
            println!("Path:  {}", w.info.exe_path);
            println!("\nLink it with: ferrokey rule add <entry> --exe \"{}\"", w.info.exe_name());
        }

        Cmd::Type { entry, delay } => {
            let v = open(&cli)?;
            let e = &v.data.entries[v.find(entry)?];
            let actions = autotype::plan(e, e.sequence())?;
            println!("Typing \"{}\" in {delay}s: focus the login field now.", e.title);
            std::thread::sleep(Duration::from_secs(*delay));
            autotype::execute(&actions, 20)?;
        }

        Cmd::Run { hotkey, lock_after } => {
            let hk = daemon::parse_hotkey(hotkey)?;
            let v = open(&cli)?;
            let d = daemon::Daemon::new(v, Duration::from_secs((*lock_after).max(1) * 60));
            daemon::run(d, hk, hotkey)?;
        }

        Cmd::Passwd => {
            let mut v = open(&cli)?;
            let pw = new_password()?;
            v.change_password(&pw)?;
            println!("Master password changed.");
        }

        Cmd::Sync { device } => {
            let adb = adb::Adb::find().context("adb isn't installed (it comes with Android platform-tools)")?;
            let found = adb.devices()?;
            let serial = match (device, found.as_slice()) {
                (Some(d), _) => d.clone(),
                (None, []) => bail!("no phone found: plug it in and turn on USB debugging"),
                (None, [d]) if !d.ready => bail!("allow USB debugging for this PC on your phone, then try again"),
                (None, [d]) => d.serial.clone(),
                (None, many) => {
                    let ids: Vec<&str> = many.iter().map(|d| d.serial.as_str()).collect();
                    bail!("several phones are connected, pick one with --device: {}", ids.join(", "))
                }
            };
            let path = std::path::absolute(vault_path(&cli)?)?;
            let mut v = open(&cli)?;
            for _ in 0..3 {
                let job = match sync::pull(&adb, &serial, &path)? {
                    sync::Pulled::NoApp => bail!("the Ferrokey app isn't installed on that phone"),
                    sync::Pulled::NeverOpened => bail!("open Ferrokey on the phone once, then try again"),
                    sync::Pulled::UpToDate => {
                        println!("Already up to date.");
                        return Ok(());
                    }
                    sync::Pulled::Ready(j) => j,
                };
                let (needed, rep) = sync::apply(&mut v, job.file.as_deref(), job.unchanged, job.last_sync)?;
                if sync::push(&adb, &job, &path, needed)? {
                    println!("{}.", sync::describe(&rep));
                    return Ok(());
                }
            }
            bail!("the vault on the phone keeps changing; try again in a moment");
        }
    }
    Ok(())
}

