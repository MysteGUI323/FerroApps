//! The two programs together, each test in a folder and with a tray program of its own. The icons show for a moment.
// Release builds ignore FERROKEY_TEST_DIR and would use the user's own folder.
#![cfg(debug_assertions)]

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use std::{env, thread};

use ferrokey_core::entry::Entry;
use ferrokey_service::store::Store;
use tempfile::{TempDir, tempdir};
use windows::Win32::Foundation::{FILETIME, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Console::{
    CONSOLE_MODE, COORD, GetConsoleMode, GetConsoleProcessList, INPUT_RECORD, INPUT_RECORD_0, KEY_EVENT,
    KEY_EVENT_RECORD, KEY_EVENT_RECORD_0, LEFT_CTRL_PRESSED, RIGHT_ALT_PRESSED, ReadConsoleOutputCharacterW,
    WriteConsoleInputW,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetProcessId, GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW,
    TerminateProcess, WaitForInputIdle, WaitForSingleObject,
};
use windows::core::PWSTR;

const LONG: Duration = Duration::from_secs(60);
const PW: &str = "pässwörd 🔑 1";
/// The password's own line.
const AUTH: &str = "pässwörd 🔑 1\n";

// ---------------------------------------------------------------- the programs

fn cli() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_ferrokey"))
}

/// The tray program beside the command line, which cargo doesn't build for this test by itself.
fn gui() -> PathBuf {
    static BUILT: OnceLock<()> = OnceLock::new();
    BUILT.get_or_init(|| {
        let target = cli().parent().unwrap().parent().unwrap();
        let cargo = env::var_os("CARGO").unwrap_or("cargo".into());
        let built = Command::new(cargo)
            .args(["build", "--quiet", "-p", "ferrokey-app", "--target-dir"])
            .arg(target)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .unwrap();
        assert!(built.success());
    });
    cli().with_file_name("ferrokey-gui.exe")
}

/// A tray program of ours. Ended when dropped, so also when a test fails.
struct Tray(OwnedHandle);

impl Tray {
    /// Start `gui` and wait until it answers.
    fn start(gui: &Path, dir: &Path) -> Self {
        let mut started = Command::new(gui);
        started.arg("--tray").env("FERROKEY_TEST_DIR", dir);
        started.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let tray = Self(started.spawn().unwrap().into());
        // It waits for messages once everything is up.
        assert_eq!(unsafe { WaitForInputIdle(tray.handle(), LONG.as_millis() as u32) }, 0);
        tray
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    fn id(&self) -> u32 {
        unsafe { GetProcessId(self.handle()) }
    }

    fn runs(&self) -> bool {
        unsafe { WaitForSingleObject(self.handle(), 0) != WAIT_OBJECT_0 }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = TerminateProcess(self.handle(), 1);
            WaitForSingleObject(self.handle(), 20_000);
        }
    }
}

/// The tray programs that `parent` started. The user's own has the same name, so the name alone never counts:
/// it has to be the file `gui`, and `parent`, whose id nobody else can have while we hold it, must have started it.
fn started_by(parent: &Child, gui: &Path) -> Vec<Tray> {
    let mut found = Vec::new();
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).unwrap();
        let _close = OwnedHandle::from_raw_handle(all.0);
        let mut p = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(all, &mut p).is_ok();
        while more {
            if p.th32ParentProcessID == parent.id() {
                let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE;
                if let Ok(process) = OpenProcess(access, false, p.th32ProcessID) {
                    let process = OwnedHandle::from_raw_handle(process.0);
                    let handle = HANDLE(process.as_raw_handle());
                    // An older one was started by an earlier program with the same id.
                    let newer = born(handle) >= born(HANDLE(parent.as_raw_handle()));
                    if newer && file_of(handle).canonicalize().unwrap() == gui.canonicalize().unwrap() {
                        found.push(Tray(process));
                    }
                }
            }
            more = Process32NextW(all, &mut p).is_ok();
        }
    }
    found
}

fn born(process: HANDLE) -> u64 {
    let mut times = [FILETIME::default(); 4];
    let [made, ended, kernel, user] = &mut times;
    unsafe { GetProcessTimes(process, made, ended, kernel, user) }.unwrap();
    (u64::from(times[0].dwHighDateTime) << 32) | u64::from(times[0].dwLowDateTime)
}

fn file_of(process: HANDLE) -> PathBuf {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.unwrap();
    OsString::from_wide(&buf[..len as usize]).into()
}

// ---------------------------------------------------------------- one test's own Ferrokey

struct Trial {
    /// First, so they have ended before the folder is deleted.
    trays: Mutex<Vec<Tray>>,
    dir: TempDir,
    cli: PathBuf,
    gui: PathBuf,
}

impl Trial {
    /// With the tray program running.
    fn new() -> Self {
        let t = Self::without_tray();
        t.trays.lock().unwrap().push(Tray::start(&t.gui, t.dir.path()));
        t
    }

    fn without_tray() -> Self {
        Self { trays: Mutex::default(), dir: tempdir().unwrap(), cli: cli().into(), gui: gui() }
    }

    /// With a vault in it.
    fn with_vault() -> Self {
        let t = Self::new();
        t.run(&["init"], &AUTH.repeat(2)).ok();
        t
    }

    fn vault(&self) -> PathBuf {
        self.dir.path().join("vault.fkv")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.cli);
        c.args(args).env("FERROKEY_TEST_DIR", self.dir.path());
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    }

    /// Run the command line with this input, to the end of its output.
    fn run(&self, args: &[&str], input: &str) -> Ran {
        self.run_command(self.command(args), input)
    }

    /// The same, when whoever reads its output is gone already.
    fn run_unheard(&self, args: &[&str], input: &str) -> Ran {
        let (reader, writer) = io::pipe().unwrap();
        drop(reader);
        let mut c = self.command(args);
        c.stdout(writer);
        self.run_command(c, input)
    }

    fn run_command(&self, mut command: Command, input: &str) -> Ran {
        let mut child = command.spawn().unwrap();
        // It holds the other end of the output.
        drop(command);
        let mut stdin = child.stdin.take().unwrap();
        // It may well stop before it has read everything.
        let _ = stdin.write_all(input.as_bytes());
        drop(stdin);
        self.finish(child)
    }

    fn finish(&self, mut child: Child) -> Ran {
        let out = child.stdout.take().map(collect);
        let err = child.stderr.take().map(collect);
        let start = Instant::now();
        let read = |from: Option<Receiver<Vec<u8>>>| {
            from.map(|r| r.recv_timeout(LONG.saturating_sub(start.elapsed()))).transpose()
        };
        let (out, err) = (read(out), read(err));
        if out.is_err() || err.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().unwrap();
        // Before anything can fail, so none is left behind.
        let trays = started_by(&child, &self.gui);
        let started = trays.len();
        self.trays.lock().unwrap().extend(trays);
        let text = |raw: Result<Option<Vec<u8>>, _>| {
            let raw = raw.expect("its output never ended").unwrap_or_default();
            String::from_utf8(raw).expect("its output isn't UTF-8")
        };
        Ran { code: status.code(), out: text(out), err: text(err), started }
    }

    /// How many tray programs run here.
    fn running(&self) -> usize {
        self.trays.lock().unwrap().iter().filter(|t| t.runs()).count()
    }

    fn end_tray(&self) {
        self.trays.lock().unwrap().clear();
    }
}

fn collect(mut from: impl Read + Send + 'static) -> Receiver<Vec<u8>> {
    let (tell, told) = mpsc::channel();
    thread::spawn(move || {
        let mut all = Vec::new();
        from.read_to_end(&mut all).unwrap();
        let _ = tell.send(all);
    });
    told
}

/// What came of one command.
struct Ran {
    code: Option<i32>,
    out: String,
    err: String,
    /// How many tray programs it started.
    started: usize,
}

impl Ran {
    #[track_caller]
    fn ok(self) -> Self {
        assert_eq!(self.code, Some(0), "{}{}", self.out, self.err);
        self
    }

    #[track_caller]
    fn fails(self) -> Self {
        assert_eq!(self.code, Some(1), "{}{}", self.out, self.err);
        assert!(self.err.contains("error: ") && self.out.is_empty(), "{}{}", self.out, self.err);
        self
    }

    fn all(&self) -> String {
        format!("{}{}", self.out, self.err)
    }

    #[track_caller]
    fn contains(self, text: &str) -> Self {
        assert!(self.all().contains(text), "no {text:?} in: {}", self.all());
        self
    }

    #[track_caller]
    fn lacks(self, text: &str) -> Self {
        assert!(!self.all().contains(text), "{text:?} in: {}", self.all());
        self
    }
}

// ---------------------------------------------------------------- using it

#[test]
fn a_vault_from_start_to_finish() {
    let t = Trial::new();
    t.run(&["init"], "pässwörd 🔑 1\npässwörd 🔑 1\n").ok();
    t.run(&["add", "Discord", "-u", "alice", "--url", "https://discord.com"], "pässwörd 🔑 1\n s3cret 🙂 \n").ok();
    t.run(&["show", "discord", "--reveal"], "pässwörd 🔑 1\n").ok().contains("Password:  s3cret 🙂 ");
    t.run(&["show", "discord"], "pässwörd 🔑 1\n").ok().lacks("s3cret");
    t.run(&["rule", "add", "discord", "--exe", "Discord.exe"], "pässwörd 🔑 1\n").ok();
    t.run(&["match", "--exe", "Discord.exe"], "pässwörd 🔑 1\n").ok().contains("would type \"Discord\" right away");
    t.run(&["list"], "wrong password\n").fails().contains("wrong master password");
    t.run(&["rm", "discord"], "pässwörd 🔑 1\n").ok();
    t.run(&["list"], "pässwörd 🔑 1\n").ok().contains("0 entries");
    assert_eq!(t.running(), 1);
}

#[test]
fn output_is_as_before() {
    let t = Trial::with_vault();
    // Windows line endings, as from `echo` or a file made with Notepad.
    let added = t.run(&["add", "Bänk 🏦", "--email", "al@example.com"], "pässwörd 🔑 1\r\nzebra \r\n").ok();
    let id = added.out.strip_prefix("Added ").unwrap()[..8].to_string();
    assert_eq!(added.out, format!("Added {id}  Bänk 🏦\n"));
    t.run(&["add", "Älpha", "-u", "bob", "--url", "https://a.example", "-g", "12"], AUTH).ok();

    // The questions aren't part of the output, which a script may be reading.
    let listed = t.run(&["list"], AUTH).ok();
    let line = format!("{id}  {:<28} al@example.com\n", "Bänk 🏦");
    assert!(listed.out.starts_with(&line) && listed.out.ends_with("2 entries\n"), "{}", listed.out);
    assert!(listed.err.contains("Master password: "));
    t.run(&["list", "a.example"], AUTH).ok().contains("Älpha").contains("1 entries").lacks("Bänk");

    let shown = t.run(&["show", &id[..5], "--reveal"], AUTH).ok().out;
    let whole = shown.lines().find_map(|l| l.strip_prefix("ID:       ")).unwrap().to_string();
    assert!(whole.starts_with(&id));
    let expected = format!(
        "Title:    Bänk 🏦\nID:       {whole}\nUsername: \nEmail:    al@example.com\nPassword: zebra \n\
         Sequence: {{USERNAME}}{{TAB}}{{PASSWORD}}{{ENTER}}\n"
    );
    assert_eq!(shown, expected);
    let shown = t.run(&["show", "älpha", "--reveal"], AUTH).ok().out;
    let made = shown.lines().find_map(|l| l.strip_prefix("Password: ")).unwrap();
    assert_eq!(made.len(), 12);
}

#[test]
fn rules_and_sequences() {
    let t = Trial::with_vault();
    t.run(&["add", "Steam"], &format!("{AUTH}x\n")).ok();
    let rule = |args: &[&str]| t.run(&[&["rule"], args].concat(), AUTH);
    rule(&["list", "steam"]).ok().contains("\"Steam\" has no rules");
    assert_eq!(rule(&["add", "steam", "--exe", "steam.exe"]).ok().out, "Linked \"Steam\" to exe = steam.exe\n");
    rule(&["add", "steam", "--title", "re:^Sign in$"]).ok();
    assert_eq!(rule(&["list", "steam"]).ok().out, "1) exe = steam.exe\n2) title ~ re:^Sign in$\n");
    rule(&["list"]).ok().contains("exe = steam.exe  |  title ~ re:^Sign in$");
    t.run(&["list"], AUTH).ok().contains("(linked)");
    rule(&["rm", "steam", "3"]).fails().contains("no rule 3");
    assert_eq!(rule(&["rm", "steam", "1"]).ok().out, "Removed rule: exe = steam.exe\n");
    t.run(&["match", "--exe", "steam.exe"], AUTH).ok().contains("Nothing matches.");
    t.run(&["match", "--title", "Sign in"], AUTH).ok().contains("score  60 (rule)");

    let seq = "{USERNAME}{ENTER}{DELAY 800}{PASSWORD}";
    assert_eq!(t.run(&["seq", "steam", seq], AUTH).ok().out, format!("Sequence for \"Steam\": {seq}\n"));
    // The other fields and the remaining rule are still there.
    let shown = t.run(&["show", "steam", "--reveal"], AUTH).ok();
    shown.contains(&format!("Sequence: {seq}")).contains("Password: x\n").contains("Rule 1:   title ~ re:^Sign in$");
    t.run(&["seq", "steam"], AUTH).ok().contains("{USERNAME}{TAB}{PASSWORD}{ENTER}");
    // Wrong before anyone has to type a password.
    t.run(&["seq", "steam", "{PASWORD}"], "").fails().contains("unknown placeholder").lacks("Master password");
    rule(&["add", "steam"]).fails().contains("give --exe, --title, or both").lacks("Master password");
    rule(&["add", "steam", "--title", "re:("]).fails().lacks("Master password");
}

#[test]
fn an_import_says_what_it_did() {
    let t = Trial::with_vault();
    let file = t.dir.path().join("expört.csv");
    fs::write(&file, "name,username,password\nA,u,zebra\nB,u,zebra\n").unwrap();
    // By its name only: the tray program's folder is another one.
    let import = || {
        let mut c = t.command(&["import", "protonpass", "expört.csv"]);
        let mut child = c.current_dir(t.dir.path()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(AUTH.as_bytes()).unwrap();
        t.finish(child).ok()
    };
    let first = import().contains("2 logins -> 2 added, 0 updated, 0 unchanged, 0 kept.");
    first.contains("delete expört.csv now").lacks("zebra").lacks("Kept:");
    import().contains("2 logins -> 0 added, 0 updated, 2 unchanged, 0 kept.");
    t.run(&["import", "protonpass", "gone.csv"], AUTH).fails().contains("gone.csv").lacks("Master password");
}

#[test]
fn a_new_master_password() {
    let t = Trial::with_vault();
    t.run(&["passwd"], &format!("{AUTH}another päss 🔑\nanother päss 🔑\n")).ok().contains("Master password changed.");
    t.run(&["list"], AUTH).fails().contains("wrong master password");
    t.run(&["list"], "another päss 🔑\n").ok();
    t.run(&["passwd"], "another päss 🔑\nshort\n").fails().contains("at least 10 characters");
    t.run(&["passwd"], "another päss 🔑\nlong enough 1\nlong enough 2\n").fails().contains("don't match");
    t.run(&["passwd"], "another päss 🔑\n").fails().contains("ended before a password");
    t.run(&["list"], "another päss 🔑\n").ok();
}

#[test]
fn the_password_is_asked_for_only_when_it_helps() {
    let t = Trial::new();
    let vault = t.vault();
    let none = t.run(&["list"], AUTH).fails().contains(&format!("there's no vault at {}", vault.display()));
    none.contains("put it back there").contains("run `ferrokey init`").lacks("password").lacks("backup");
    t.run(&["init"], &AUTH.repeat(2)).ok().contains(vault.to_str().unwrap());
    t.run(&["init"], &AUTH.repeat(2)).fails().contains("already exists").lacks("password");
    // The login's own only after the master password was right.
    t.run(&["add", "A"], "wrong password\nzebra\n").fails().lacks("Password for this entry").lacks("zebra");
}

#[test]
fn a_backup_without_its_vault_is_pointed_out_before_any_password() {
    let t = Trial::with_vault();
    t.run(&["add", "A"], &format!("{AUTH}x\n")).ok();
    let backup = t.dir.path().join("vault.bak");
    let raw = fs::read(&backup).unwrap();
    fs::remove_file(t.vault()).unwrap();
    for args in [&["list"][..], &["init"], &["add", "B"], &["passwd"], &["rm", "a"]] {
        let ran = t.run(args, &AUTH.repeat(3)).fails().contains("the vault file is gone").lacks("password");
        ran.contains(&format!("there's a backup at {}", backup.display()))
            .contains("Recycle Bin")
            .contains("rename the backup to vault.fkv")
            .contains("may lack your latest change");
    }
    assert!(!t.vault().exists() && fs::read(&backup).unwrap() == raw);
    // The advice works.
    fs::rename(&backup, t.vault()).unwrap();
    t.run(&["list"], AUTH).ok().contains("0 entries");
}

#[test]
fn a_saved_change_is_no_failure_when_nobody_reads_the_output() {
    let t = Trial::new();
    let file = t.dir.path().join("export.csv");
    fs::write(&file, "name,username,password\nImported,u,zebra\n").unwrap();
    let login = format!("{AUTH}zebra\n");
    let passwords = format!("{AUTH}another päss\nanother päss\n");
    for (args, input) in [
        (&["init"][..], AUTH.repeat(2).as_str()),
        (&["add", "A"], &login),
        (&["rule", "add", "a", "--exe", "a.exe"], AUTH),
        (&["rule", "rm", "a", "1"], AUTH),
        (&["seq", "a", "{PASSWORD}"], AUTH),
        (&["import", "protonpass", file.to_str().unwrap()], AUTH),
        (&["rm", "imported"], AUTH),
        (&["passwd"], &passwords),
    ] {
        let ran = t.run_unheard(args, input).ok().contains("saved, but the output can't be written");
        ran.lacks("error").lacks("zebra");
    }
    t.run(&["show", "a"], "another päss\n").ok().contains("Sequence: {PASSWORD}\n").lacks("Rule");
    t.run(&["list"], "another päss\n").ok().contains("1 entries");
    // Without a change, the output was all there was to it.
    t.run_unheard(&["list"], "another päss\n").fails().contains("the output can't be written").lacks("saved");
}

/// Some programs put one in front of what they pipe.
#[test]
fn a_byte_order_mark_is_not_part_of_the_password() {
    let t = Trial::new();
    t.run(&["init"], &format!("\u{feff}{}", AUTH.repeat(2))).ok();
    t.run(&["list"], AUTH).ok();
    t.run(&["list"], &format!("\u{feff}{AUTH}")).ok();
    // Only one, and only at the very start.
    t.run(&["list"], &format!("\u{feff}\u{feff}{AUTH}")).fails().contains("wrong master password");
    t.run(&["add", "A"], &format!("\u{feff}{AUTH}\u{feff}x\n")).ok();
    t.run(&["show", "a", "--reveal"], AUTH).ok().contains("Password: \u{feff}x\n");
}

#[test]
fn show_hides_notes_and_passwords_in_links() {
    let t = Trial::with_vault();
    let mut e = Entry::new("A", 1);
    e.notes = "zebra\nnotes".into();
    e.urls = ["https://b.example/x", "https://bob:zebra@a.example/x", "bob:zebra@a.example/x"].map(Into::into).into();
    Store::open(&t.vault(), PW).unwrap().change(|d| d.entries.push(e)).unwrap();
    let shown = t.run(&["show", "a"], AUTH).ok().contains("\nNotes: hidden (use --reveal)\n");
    let shown = shown.contains("URL:      https://b.example/x\nURL:      a.example\nURL:      hidden (use --reveal)\n");
    shown.lacks("zebra").lacks("bob");
    let shown = t.run(&["show", "a", "--reveal"], AUTH).ok().contains("Notes:\nzebra\nnotes\n");
    shown.contains("URL:      https://bob:zebra@a.example/x\nURL:      bob:zebra@a.example/x\n").lacks("hidden");
}

#[test]
fn what_needs_no_vault_starts_nothing() {
    let t = Trial::without_tray();
    let made = t.run(&["gen", "20", "--no-symbols"], "").ok();
    assert!(made.out.len() == 21 && made.out.trim_end().chars().all(|c| c.is_ascii_alphanumeric()));
    t.run(&["gen", "5"], "").fails().contains("between 8 and 256");
    // clap's own code for wrong arguments.
    for wrong in [&["list", "a", "b"][..], &["--vault", "x", "list"], &["run"], &["sync"], &[]] {
        assert_eq!(t.run(wrong, "").code, Some(2), "{wrong:?}");
    }
    assert!(t.running() == 0 && fs::read_dir(t.dir.path()).unwrap().next().is_none());
}

// ---------------------------------------------------------------- the tray program

/// `run` reads the output to its end, which would never come if the tray program held on to it.
#[test]
fn it_starts_the_tray_program_and_lets_go_of_it() {
    let t = Trial::without_tray();
    let first = t.run(&["init"], &AUTH.repeat(2)).ok();
    assert_eq!((first.started, t.running()), (1, 1));
    let second = t.run(&["list"], AUTH).ok();
    assert_eq!((second.started, t.running()), (0, 1));
}

#[test]
fn two_at_once_share_one_tray_program() {
    let t = Trial::without_tray();
    Store::create(&t.vault(), PW, Default::default()).unwrap();
    thread::scope(|s| {
        let both = [(); 2].map(|()| s.spawn(|| t.run(&["list"], AUTH)));
        for ran in both {
            ran.join().unwrap().ok().contains("0 entries");
        }
    });
    assert_eq!(t.running(), 1);
}

/// It could be anything, so it must not get the password.
#[test]
fn another_program_in_its_place_gets_nothing() {
    let t = Trial::without_tray();
    let elsewhere = tempdir().unwrap();
    let copy = elsewhere.path().join("ferrokey-gui.exe");
    fs::copy(&t.gui, &copy).unwrap();
    let other = Tray::start(&copy, t.dir.path());
    let ran = t.run(&["list"], AUTH).fails().contains("another program answers").lacks("password");
    assert!(ran.started == 0 && other.runs());
    drop(other);
}

#[test]
fn a_tray_program_that_ends_at_once_is_reported() {
    let folder = tempdir().unwrap();
    let mut t = Trial::without_tray();
    (t.cli, t.gui) = (folder.path().join("ferrokey.exe"), folder.path().join("ferrokey-gui.exe"));
    fs::copy(cli(), &t.cli).unwrap();
    t.run(&["list"], AUTH).fails().contains("can't start").contains("ferrokey-gui.exe");

    // The command line itself doesn't know `--tray`, so it ends at once.
    fs::copy(cli(), &t.gui).unwrap();
    // After the full wait it would say that the tray program doesn't answer.
    t.run(&["list"], AUTH).fails().contains("ended right after it was started").lacks("password");
}

// ---------------------------------------------------------------- when something comes in between

/// `add`, stopped where it asks for the login's password.
fn half_an_add(t: &Trial) -> (Child, ChildStdin) {
    let mut child = t.command(&["add", "Late"]).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(AUTH.as_bytes()).unwrap();
    let mut err = child.stderr.take().unwrap();
    let said = read_until(&mut err, "Password for this entry: ");
    child.stderr = Some(err);
    if !said {
        let _ = child.kill();
        t.finish(child);
        panic!("it never asked");
    }
    (child, stdin)
}

fn read_until(from: &mut ChildStderr, end: &str) -> bool {
    let (mut all, mut byte) = (Vec::new(), [0]);
    while !all.ends_with(end.as_bytes()) {
        if !matches!(from.read(&mut byte), Ok(1)) {
            return false;
        }
        all.push(byte[0]);
    }
    true
}

#[test]
fn a_vault_changed_meanwhile_is_not_overwritten() {
    let t = Trial::with_vault();
    let (child, mut stdin) = half_an_add(&t);
    Store::open(&t.vault(), PW).unwrap().change(|d| d.entries.push(Entry::new("From elsewhere", 1))).unwrap();
    stdin.write_all(b"zebra\n").unwrap();
    t.finish(child).fails().contains("nothing was saved").contains("try again").lacks("zebra");
    t.run(&["list"], AUTH).ok().contains("From elsewhere").contains("1 entries");
}

#[test]
fn a_vault_gone_meanwhile_is_told_to_the_command_line_in_its_own_words() {
    let t = Trial::with_vault();
    let (child, mut stdin) = half_an_add(&t);
    let raw = fs::read(t.vault()).unwrap();
    fs::remove_file(t.vault()).unwrap();
    stdin.write_all(b"zebra\n").unwrap();
    let ran = t.finish(child).fails().contains(&format!("the vault file {} is gone", t.vault().display()));
    ran.contains("nothing was saved").contains("Put it back").contains("run the command again").lacks("write down");
    assert!(!t.vault().exists());
    fs::write(t.vault(), raw).unwrap();
    t.run(&["list"], AUTH).ok().contains("0 entries");
}

#[test]
fn a_lost_connection_leaves_the_change_open() {
    let t = Trial::with_vault();
    let (child, mut stdin) = half_an_add(&t);
    t.end_tray();
    stdin.write_all(b"zebra\n").unwrap();
    let ran = t.finish(child).fails().contains("may or may not have been saved").lacks("zebra");
    assert_eq!(ran.started, 0);
}

// ---------------------------------------------------------------- typing at a console

const CONSOLE_TEST: &str = "FERROKEY_CONSOLE_TEST";
/// With characters that keys, AltGr, Alt codes and the emoji panel make.
const TYPED: &str = "pässwörd 🔑 €1";

/// In a console of its own, which has no window, so nothing goes through the user's.
/// Also: the tray program it starts stays out of that console.
#[test]
fn a_password_typed_at_a_console_stays_hidden() {
    // Its own tray program is part of the test inside, and ended there.
    let t = Trial::without_tray();
    let status = Command::new(env::current_exe().unwrap())
        .args(["--exact", "inside_a_console", "--ignored"])
        .env(CONSOLE_TEST, "1")
        .env("FERROKEY_TEST_DIR", t.dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .status()
        .unwrap();
    let said = fs::read_to_string(t.dir.path().join("said")).unwrap_or_default();
    assert!(status.success(), "{said}");
    assert_eq!(said.matches('*').count(), 2 * TYPED.chars().count() + 1, "{said}");
    assert!(said.contains("Created vault") && !said.contains("wörd"), "{said}");
    t.run(&["list"], &format!("{TYPED}\n")).ok();
}

#[test]
#[ignore = "only the test above runs it, in a console of its own"]
fn inside_a_console() {
    if env::var_os(CONSOLE_TEST).is_none() {
        return;
    }
    let open = |name| OpenOptions::new().read(true).write(true).open(name).unwrap();
    let (keyboard, screen): (File, File) = (open("CONIN$"), open("CONOUT$"));
    let mode = || {
        let mut mode = CONSOLE_MODE::default();
        unsafe { GetConsoleMode(HANDLE(keyboard.as_raw_handle()), &mut mode) }.unwrap();
        mode
    };
    let before = mode();
    // One letter too many, taken back.
    let keys: Vec<INPUT_RECORD> = format!("{TYPED}x\x08\r{TYPED}\r").encode_utf16().flat_map(key).collect();
    let mut written = 0;
    unsafe { WriteConsoleInputW(HANDLE(keyboard.as_raw_handle()), &keys, &mut written) }.unwrap();
    assert_eq!(written as usize, keys.len());

    // The outputs are files, so anything on the screen is Windows showing what's typed.
    let dir = PathBuf::from(env::var_os("FERROKEY_TEST_DIR").unwrap());
    let said = File::create(dir.join("said")).unwrap();
    let mut child = Command::new(cli())
        .arg("init")
        .stdin(keyboard.try_clone().unwrap())
        .stdout(said.try_clone().unwrap())
        .stderr(said)
        .spawn()
        .unwrap();
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > LONG {
            child.kill().unwrap();
        }
        thread::sleep(Duration::from_millis(20));
    };
    // Dropped here even if something below fails.
    let trays = started_by(&child, &cli().with_file_name("ferrokey-gui.exe"));
    assert!(status.success());
    // Ctrl+C and closing the window reach every program of the console, so the tray program mustn't be one.
    let mut here = [0; 16];
    let count = unsafe { GetConsoleProcessList(&mut here) } as usize;
    assert!(here[..count].contains(&std::process::id()));
    assert!(trays.len() == 1 && trays[0].runs() && !here[..count].contains(&trays[0].id()));

    let (mut shown, mut len) = ([0u16; 400], 0);
    let at = COORD { X: 0, Y: 0 };
    unsafe { ReadConsoleOutputCharacterW(HANDLE(screen.as_raw_handle()), &mut shown, at, &mut len) }.unwrap();
    assert_eq!(String::from_utf16_lossy(&shown[..len as usize]).trim(), "");
    assert_eq!(mode(), before);
}

/// How the console reports one UTF-16 unit.
fn key(unit: u16) -> Vec<INPUT_RECORD> {
    const ALT: u16 = 0x12;
    let event = |down: bool, code: u16, unit: u16, state: u32| {
        let key = KEY_EVENT_RECORD {
            bKeyDown: down.into(),
            wRepeatCount: 1,
            wVirtualKeyCode: code,
            wVirtualScanCode: 0,
            uChar: KEY_EVENT_RECORD_0 { UnicodeChar: unit },
            dwControlKeyState: state,
        };
        INPUT_RECORD { EventType: KEY_EVENT as u16, Event: INPUT_RECORD_0 { KeyEvent: key } }
    };
    match unit {
        // AltGr counts as Ctrl and Alt.
        0x20AC => [true, false].map(|down| event(down, 0x45, unit, RIGHT_ALT_PRESSED | LEFT_CTRL_PRESSED)).into(),
        // Not on every keyboard: pasted, they come as if typed with Alt and the number pad.
        0xE4 | 0xD800..0xE000 => vec![event(true, ALT, 0, 0), event(false, ALT, unit, 0)],
        _ => [true, false].map(|down| event(down, 0, unit, 0)).into(),
    }
}
