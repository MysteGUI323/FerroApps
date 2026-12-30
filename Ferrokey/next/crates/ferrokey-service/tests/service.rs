use std::cell::Cell;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ferrokey_core::edit::Fields;
use ferrokey_core::entry::{Entry, MatchRule, VaultData};
use ferrokey_core::vault::KdfParams;
use ferrokey_service::config::Config;
use ferrokey_service::proto::{self, Code, Envelope, MAX_LINE, Reply, Request, Response, Summary};
use ferrokey_service::server::{Handle, spawn};
use ferrokey_service::service::{ClientId, Role, Service};
use ferrokey_service::store::Store;
use tempfile::{TempDir, tempdir};
use uuid::Uuid;

const PW: &str = "pässwörd 🔑 1";
const OTHER_PW: &str = "another password";
const FAST: KdfParams = KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 };

fn vault(dir: &TempDir) -> PathBuf {
    dir.path().join("vault.fkv")
}

/// A folder without a vault, and the service for it.
fn empty() -> (TempDir, Service) {
    let dir = tempdir().unwrap();
    let s = Service::with_kdf(dir.path().into(), Config::load(dir.path()), FAST);
    (dir, s)
}

fn with_settings(dir: &TempDir, settings: serde_json::Value) -> Service {
    fs::write(dir.path().join("config.json"), settings.to_string()).unwrap();
    Service::with_kdf(dir.path().into(), Config::load(dir.path()), FAST)
}

/// The same with a vault holding one login: alice, with something in every secret field.
fn service_with(title: &str) -> (TempDir, Service, Uuid) {
    let (dir, s) = empty();
    let mut e = Entry::new(title, 10);
    e.username = "alice".into();
    e.password = "zebra-password".into();
    e.notes = "zebra-notes".into();
    e.totp = "ZEBRATOTP".into();
    let id = e.id;
    Store::create(&vault(&dir), PW, FAST).unwrap().change(|d| d.entries.push(e)).unwrap();
    (dir, s, id)
}

/// What another program does to the vault.
fn outside(dir: &TempDir, f: impl FnOnce(&mut VaultData)) {
    Store::open(&vault(dir), PW).unwrap().change(f).unwrap();
}

fn pw(p: &str) -> zeroize::Zeroizing<String> {
    p.to_string().into()
}

fn unlock(p: &str) -> Request {
    Request::Unlock { password: pw(p) }
}

fn auth(p: &str) -> Request {
    Request::Auth { password: pw(p) }
}

fn create(p: &str) -> Request {
    Request::Create { password: pw(p) }
}

fn list(query: &str) -> Request {
    Request::List { query: query.into() }
}

fn change_password(new: &str) -> Request {
    Request::ChangePassword { new: pw(new) }
}

fn titled(title: &str) -> Fields {
    Fields { title: title.into(), ..Default::default() }
}

fn add(title: &str) -> Request {
    Request::Put { id: Uuid::new_v4(), before: None, after: titled(title) }
}

fn exe_rule(exe: &str) -> MatchRule {
    MatchRule { exe: Some(exe.into()), ..Default::default() }
}

fn title_rule(title: &str) -> MatchRule {
    MatchRule { title: Some(title.into()), ..Default::default() }
}

fn window(s: &mut Service, now: Instant) -> ClientId {
    let c = s.connect(Role::Window);
    s.handle(c, unlock(PW), now).unwrap();
    c
}

fn cli(s: &mut Service, now: Instant) -> ClientId {
    let c = s.connect(Role::Cli);
    s.handle(c, auth(PW), now).unwrap();
    c
}

#[track_caller]
fn refused(r: Response, code: Code) -> String {
    let f = r.unwrap_err();
    assert_eq!(f.code, code, "{}", f.message);
    assert!(!f.message.contains("zebra") && !f.message.is_empty(), "{}", f.message);
    f.message
}

#[track_caller]
fn summaries(r: Response) -> Vec<Summary> {
    match r.unwrap() {
        Reply::List(all) => all,
        r => panic!("{r:?}"),
    }
}

#[track_caller]
fn titles(r: Response) -> Vec<String> {
    summaries(r).into_iter().map(|s| s.title).collect()
}

#[track_caller]
fn fields(r: Response) -> Fields {
    match r.unwrap() {
        Reply::Login { fields, .. } => fields,
        r => panic!("{r:?}"),
    }
}

#[track_caller]
fn saved(r: Response) -> String {
    match r.unwrap() {
        Reply::Saved { change, .. } => change,
        r => panic!("{r:?}"),
    }
}

/// `Status` as (exists, locked).
#[track_caller]
fn status(r: Response) -> (bool, bool) {
    match r.unwrap() {
        Reply::Status { exists, locked, .. } => (exists, locked),
        r => panic!("{r:?}"),
    }
}

/// All requests on one connection.
fn talk(h: &Handle, role: Role, all: Vec<Request>) -> Vec<Response> {
    let mut lines = Vec::new();
    let count = all.len();
    for (i, body) in all.into_iter().enumerate() {
        lines.extend_from_slice(&proto::to_line(&Envelope { id: i as u64 + 1, body }).unwrap());
    }
    let mut out = Vec::new();
    h.serve(&lines[..], &mut out, role);
    let answers = replies(&out);
    assert!(answers.iter().map(|e| e.id).eq(1..=count as u64));
    answers.into_iter().map(|e| e.body).collect()
}

fn replies(out: &[u8]) -> Vec<Envelope<Response>> {
    out.lines().map(|l| serde_json::from_str(&l.unwrap()).unwrap()).collect()
}

fn ask(h: &Handle, role: Role, r: Request) -> Response {
    talk(h, role, vec![r]).pop().unwrap()
}

// ------------------------------------------------------------ who may do what

#[test]
fn command_line_needs_the_password_even_when_unlocked() {
    let (_dir, mut s, _) = service_with("A");
    let now = Instant::now();
    window(&mut s, now);
    let c = s.connect(Role::Cli);
    refused(s.handle(c, list(""), now), Code::NotAllowed);
    s.handle(c, auth(PW), now).unwrap();
    assert_eq!(titles(s.handle(c, list(""), now)), ["A"]);
}

#[test]
fn command_line_never_unlocks_the_tray() {
    let (_dir, mut s, id) = service_with("A");
    let now = Instant::now();
    let w = s.connect(Role::Window);
    let c = cli(&mut s, now);
    assert!(!s.unlocked());
    assert_eq!(titles(s.handle(c, list(""), now)), ["A"]);
    refused(s.handle(w, list(""), now), Code::Locked);
    assert_eq!(status(s.handle(w, Request::Status, now)), (true, true));
    s.disconnect(c);
    let c = s.connect(Role::Cli);
    refused(s.handle(c, Request::Get { id }, now), Code::NotAllowed);
}

/// Every request in every state its caller can be in. Each cell starts afresh.
#[test]
fn who_may_do_what() {
    type Make = fn(Uuid) -> Request;
    let requests: [(&str, Make); 14] = [
        ("Status", |_| Request::Status),
        ("Create", |_| create(PW)),
        ("Auth", |_| auth(PW)),
        ("Unlock", |_| unlock(PW)),
        ("Lock", |_| Request::Lock),
        ("List", |_| list("")),
        ("Get", |id| Request::Get { id }),
        ("Put", |_| add("B")),
        ("Delete", |id| Request::Delete { id }),
        ("Import", |_| Request::Import { file: "relative.csv".into(), include_trash: false }),
        ("MatchWindow", |_| Request::MatchWindow { exe_path: "a.exe".into(), title: "A".into() }),
        ("ChangePassword", |_| change_password(OTHER_PW)),
        ("Auth, wrong password", |_| auth("wrong")),
        ("Unlock, wrong password", |_| unlock("wrong")),
    ];
    use Code::*;
    const OK: Option<Code> = None;
    // Window locked, window unlocked, command line without Auth, with it; then without a vault: window, command line.
    let expected: [[Option<Code>; 6]; 14] = [
        [OK, OK, OK, OK, OK, OK],
        [Some(Invalid), Some(Invalid), Some(Invalid), Some(Invalid), OK, OK],
        [Some(NotAllowed), Some(NotAllowed), OK, OK, Some(NotAllowed), Some(NoVault)],
        [OK, OK, Some(NotAllowed), Some(NotAllowed), Some(NoVault), Some(NotAllowed)],
        [OK, OK, Some(NotAllowed), Some(NotAllowed), OK, Some(NotAllowed)],
        [Some(Locked), OK, Some(NotAllowed), OK, Some(Locked), Some(NotAllowed)],
        [Some(Locked), OK, Some(NotAllowed), OK, Some(Locked), Some(NotAllowed)],
        [Some(Locked), OK, Some(NotAllowed), OK, Some(Locked), Some(NotAllowed)],
        [Some(Locked), OK, Some(NotAllowed), OK, Some(Locked), Some(NotAllowed)],
        [Some(Locked), Some(Invalid), Some(NotAllowed), Some(Invalid), Some(Locked), Some(NotAllowed)],
        [Some(Locked), OK, Some(NotAllowed), OK, Some(Locked), Some(NotAllowed)],
        [Some(Locked), OK, Some(NotAllowed), OK, Some(Locked), Some(NotAllowed)],
        [Some(NotAllowed), Some(NotAllowed), Some(WrongPassword), Some(WrongPassword), Some(NotAllowed), Some(NoVault)],
        [Some(WrongPassword), Some(WrongPassword), Some(NotAllowed), Some(NotAllowed), Some(NoVault), Some(NotAllowed)],
    ];
    let now = Instant::now();
    for ((name, request), row) in requests.iter().zip(expected) {
        for (state, code) in row.into_iter().enumerate() {
            let (_dir, mut s, id) = if state < 4 {
                service_with("A")
            } else {
                let (dir, s) = empty();
                (dir, s, Uuid::nil())
            };
            let c = match state {
                0 | 4 => s.connect(Role::Window),
                1 => window(&mut s, now),
                3 => cli(&mut s, now),
                _ => s.connect(Role::Cli),
            };
            let got = s.handle(c, request(id), now).err().map(|f| f.code);
            assert_eq!(got, code, "{name}, state {state}");
        }
    }
}

#[test]
fn unknown_connections_are_refused() {
    let (_dir, mut s, _) = service_with("A");
    let now = Instant::now();
    let (w, c) = (window(&mut s, now), cli(&mut s, now));
    s.disconnect(w);
    s.disconnect(c);
    s.disconnect(c);
    for r in [Request::Status, list(""), unlock(PW), Request::Lock] {
        refused(s.handle(w, r, now), Code::NotAllowed);
    }
    refused(s.handle(c, auth(PW), now), Code::NotAllowed);
    // The user unlocked the tray, not only that connection.
    assert!(s.unlocked());
}

// ------------------------------------------------------------ passwords

#[test]
fn wrong_password_is_reported() {
    let (_dir, mut s, _) = service_with("A");
    let now = Instant::now();
    let (w, c) = (s.connect(Role::Window), s.connect(Role::Cli));
    refused(s.handle(w, unlock("wrong"), now), Code::WrongPassword);
    assert!(!s.unlocked());
    let m = refused(s.handle(c, auth("wrong"), now), Code::WrongPassword);
    assert!(m.contains("wrong master password"), "{m}");
    refused(s.handle(c, list(""), now), Code::NotAllowed);
}

#[test]
fn the_password_is_checked_while_the_vault_is_open_too() {
    let (_dir, mut s, _) = service_with("A");
    let now = Instant::now();
    let (w, c) = (window(&mut s, now), s.connect(Role::Cli));
    refused(s.handle(c, auth("wrong"), now), Code::WrongPassword);
    refused(s.handle(c, list(""), now), Code::NotAllowed);

    // A wrong one takes back what an earlier right one gave, on that connection only.
    let other = cli(&mut s, now);
    s.handle(c, auth(PW), now).unwrap();
    refused(s.handle(c, auth("wrong"), now), Code::WrongPassword);
    refused(s.handle(c, list(""), now), Code::NotAllowed);
    s.handle(other, list(""), now).unwrap();

    // For the window it changes nothing, not even when it locks.
    refused(s.handle(w, unlock("wrong"), now + Duration::from_secs(600)), Code::WrongPassword);
    assert!(s.unlocked());
    s.handle(other, list(""), now).unwrap();
    s.tick(now + Duration::from_secs(15 * 60 + 1));
    assert!(!s.unlocked());
}

#[test]
fn a_new_vault_is_open_for_its_maker_only() {
    let now = Instant::now();
    for role in [Role::Window, Role::Cli] {
        let (dir, mut s) = empty();
        let (c, other) = (s.connect(role), s.connect(Role::Cli));
        for short in ["", "123456789", "🔑🔑🔑🔑🔑🔑🔑🔑🔑"] {
            refused(s.handle(c, create(short), now), Code::Invalid);
        }
        assert!(!vault(&dir).exists());
        s.handle(c, create("🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑"), now).unwrap();
        assert_eq!(s.unlocked(), role == Role::Window);
        assert_eq!(titles(s.handle(c, list(""), now)), [""; 0]);
        refused(s.handle(other, list(""), now), Code::NotAllowed);
        let m = refused(s.handle(c, create(PW), now), Code::Invalid);
        assert!(m.contains("vault.fkv"), "{m}");
    }
}

#[test]
fn a_new_vault_never_replaces_an_open_one_whose_file_is_gone() {
    // What's in memory may be the last copy.
    let (dir, mut s, _) = service_with("A");
    let now = Instant::now();
    let w = window(&mut s, now);
    let raw = fs::read(vault(&dir)).unwrap();
    fs::remove_file(vault(&dir)).unwrap();
    fs::remove_file(dir.path().join("vault.bak")).unwrap();
    refused(s.handle(w, create(PW), now), Code::Invalid);
    assert!(!vault(&dir).exists());
    fs::write(vault(&dir), raw).unwrap();
    assert_eq!(titles(s.handle(w, list(""), now)), ["A"]);
}

#[test]
fn a_changed_password_counts_from_then_on() {
    let (dir, mut s, _) = service_with("A");
    let now = Instant::now();
    let (w, c) = (window(&mut s, now), cli(&mut s, now));
    refused(s.handle(c, change_password("too short"), now), Code::Invalid);
    assert!(matches!(s.handle(c, change_password(OTHER_PW), now), Ok(Reply::Ok)));
    // Whoever was in stays in.
    s.handle(w, list(""), now).unwrap();
    s.handle(c, list(""), now).unwrap();
    refused(s.handle(c, auth(PW), now), Code::WrongPassword);
    s.handle(c, auth(OTHER_PW), now).unwrap();
    assert!(Store::open(&vault(&dir), OTHER_PW).is_ok());
}

// ------------------------------------------------------------ where the vault is

#[test]
fn a_vault_whose_place_is_unknown_is_not_reported_as_missing() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("config.json"), "damaged").unwrap();
    let mut s = Service::with_kdf(dir.path().into(), Config::load(dir.path()), FAST);
    let now = Instant::now();
    let (w, c) = (s.connect(Role::Window), s.connect(Role::Cli));
    for (who, r) in
        [(w, Request::Status), (c, Request::Status), (w, create(PW)), (c, create(PW)), (w, unlock(PW)), (c, auth(PW))]
    {
        let m = refused(s.handle(who, r, now), Code::Failed);
        assert!(m.contains("somewhere else"), "{m}");
    }
    assert!(!vault(&dir).exists());
}

#[test]
fn a_place_that_cant_be_looked_at_is_not_reported_as_empty() {
    let dir = tempdir().unwrap();
    let mut s = with_settings(&dir, serde_json::json!({"vault_path": dir.path().join("a<b.fkv")}));
    let c = s.connect(Role::Cli);
    assert!(refused(s.handle(c, Request::Status, Instant::now()), Code::Failed).contains("a<b.fkv"));
}

#[test]
fn status_names_a_backup_without_opening_it() {
    let (dir, mut s) = empty();
    let c = s.connect(Role::Cli);
    let now = Instant::now();
    let mut backup = || match s.handle(c, Request::Status, now).unwrap() {
        Reply::Status { backup, .. } => backup,
        r => panic!("{r:?}"),
    };
    assert_eq!(backup(), None);
    let path = dir.path().join("vault.bak");
    fs::write(&path, "").unwrap();
    // Opening it would fail.
    let _held = OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
    assert_eq!(backup(), Some(path.clone()));
    fs::write(vault(&dir), "").unwrap();
    assert_eq!(backup(), Some(path));
    // From a version that didn't say.
    let old = r#"{"Status":{"exists":true,"locked":true,"vault":"a"}}"#;
    assert!(matches!(serde_json::from_str(old).unwrap(), Reply::Status { backup: None, .. }));
}

#[test]
#[cfg(feature = "trial")]
fn trial_leaves_a_vault_elsewhere_alone() {
    let (dir, elsewhere) = (tempdir().unwrap(), tempdir().unwrap());
    let now = Instant::now();
    for path in [vault(&elsewhere), elsewhere.path().join("new").join("vault.fkv")] {
        Store::create(&vault(&elsewhere), PW, FAST).ok();
        let mut s = with_settings(&dir, serde_json::json!({"vault_path": path}));
        let c = s.connect(Role::Cli);
        for r in [Request::Status, auth(PW), create(PW)] {
            assert!(refused(s.handle(c, r, now), Code::Failed).contains("its own folder"));
        }
    }
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 1);
}

#[test]
fn status_names_the_configured_vault() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("sub").join("mine.fkv");
    let mut s = with_settings(&dir, serde_json::json!({"vault_path": path}));
    let c = s.connect(Role::Cli);
    let now = Instant::now();
    assert!(matches!(s.handle(c, Request::Status, now).unwrap(),
        Reply::Status { exists: false, locked: true, vault, .. } if vault == path));
    s.handle(c, create(PW), now).unwrap();
    assert_eq!(status(s.handle(c, Request::Status, now)), (true, true));
    assert!(path.exists());
}

// ------------------------------------------------------------ locking

#[test]
fn locks_when_idle() {
    let now = Instant::now();
    let after = |secs| now + Duration::from_secs(secs);
    // 0 was one minute in the old Ferrokey, not "never".
    for lock_minutes in [1, 0] {
        let (dir, _, _) = service_with("A");
        let mut s = with_settings(&dir, serde_json::json!({"lock_minutes": lock_minutes}));
        let w = window(&mut s, now);
        let c = cli(&mut s, now);
        s.tick(after(59));
        assert!(s.unlocked());
        // Neither of these is the user being there.
        s.handle(w, Request::Status, after(59)).unwrap();
        s.handle(c, list(""), after(59)).unwrap();
        s.tick(after(61));
        assert!(!s.unlocked());
        refused(s.handle(c, list(""), after(61)), Code::NotAllowed);

        // This is.
        s.handle(w, unlock(PW), after(100)).unwrap();
        s.handle(w, list(""), after(150)).unwrap();
        s.tick(after(205));
        assert!(s.unlocked());
        // The PC slept: the time is up before the next tick.
        refused(s.handle(w, list(""), after(9000)), Code::Locked);
        assert!(!s.unlocked());
    }
}

#[test]
fn an_idle_command_line_loses_its_access() {
    let (dir, _, _) = service_with("A");
    let mut s = with_settings(&dir, serde_json::json!({"lock_minutes": 1}));
    let now = Instant::now();
    let after = |secs| now + Duration::from_secs(secs);
    let (a, b) = (cli(&mut s, now), cli(&mut s, now));
    // Each has its own time, and asking for the status doesn't count.
    s.handle(a, list(""), after(50)).unwrap();
    s.handle(b, Request::Status, after(50)).unwrap();
    s.tick(after(61));
    s.handle(a, list(""), after(61)).unwrap();
    refused(s.handle(b, list(""), after(61)), Code::NotAllowed);
    // Also before the next tick, and whatever the user does at the window.
    let w = window(&mut s, after(100));
    refused(s.handle(a, list(""), after(122)), Code::NotAllowed);
    assert!(s.unlocked());
    s.handle(w, list(""), after(122)).unwrap();
    s.handle(a, auth(PW), after(122)).unwrap();
    s.handle(a, list(""), after(122)).unwrap();
}

#[test]
fn a_huge_idle_time_is_no_problem() {
    let (dir, _, _) = service_with("A");
    let mut s = with_settings(&dir, serde_json::json!({"lock_minutes": u64::MAX}));
    let now = Instant::now();
    window(&mut s, now);
    s.tick(now + Duration::from_secs(1_000_000));
    assert!(s.unlocked());
}

#[test]
fn lock_ends_command_line_access_too() {
    let (_dir, mut s, _) = service_with("A");
    let now = Instant::now();
    let (w, c) = (window(&mut s, now), cli(&mut s, now));
    s.handle(w, Request::Lock, now).unwrap();
    assert!(!s.unlocked());
    refused(s.handle(c, list(""), now), Code::NotAllowed);
    // Also when only the command line had it open, and when it's the tray's own menu.
    s.handle(c, auth(PW), now).unwrap();
    s.lock();
    refused(s.handle(c, list(""), now), Code::NotAllowed);
}

// ------------------------------------------------------------ lists

#[test]
fn lists_hold_no_secrets() {
    let (dir, mut s, id) = service_with("A");
    outside(&dir, |d| {
        let mut rule = exe_rule("a.exe");
        // From a newer version: nobody here knows whether it's secret.
        rule.extra.insert("later".into(), "zebra".into());
        d.entries[0].rules = vec![rule];
        d.entries[0].urls = vec!["https://bob:zebra@a.example/x?y=@z".into(), "https://b.example".into()];
        d.entries[0].email = "alice@example.com".into();
        d.entries[0].group = "Work".into();
    });
    let now = Instant::now();
    let c = cli(&mut s, now);
    let r = s.handle(c, list(""), now);
    let json = String::from_utf8(proto::to_line(&r).unwrap().to_vec()).unwrap();
    assert!(!json.to_lowercase().contains("zebra"), "{json}");
    let all = summaries(r);
    let a = &all[0];
    assert_eq!((a.id, a.title.as_str(), a.login_name.as_str(), a.group.as_str()), (id, "A", "alice", "Work"));
    assert_eq!((a.url.as_str(), &a.rules, a.has_totp), ("", &vec![exe_rule("a.exe")], true));
    // Finding it by its password would give that away too.
    assert_eq!(titles(s.handle(c, list("zebra"), now)), [""; 0]);

    // With an `@` it's the host or nothing: a password typed into a link can hold any sign.
    for (saved, shown) in [
        ("a.example", "a.example"),
        ("https://a.example/x?y=z#w", "https://a.example/x?y=z#w"),
        ("https://bob:zebra@a.example/x?y=z", "a.example"),
        ("https://bob@a.example:8080", "a.example"),
        ("https://bob:ze@bra@a.example", "a.example"),
        ("https://bob:zebra@a.example/x?y=@z", ""),
        ("bob:zebra@a.example/x", ""),
        ("bob:zebra@a.example/login?next=https://b.example", ""),
        ("//bob:zebra@a.example/x", ""),
        ("https:/bob:zebra@a.example", ""),
        ("https://bob:ze/bra@a.example", ""),
        ("https://bob:ze#bra@a.example", ""),
        ("https://bob:ze?bra@a.example", ""),
        (r"https://bob:ze\bra@a.example", ""),
        ("https://bob:z@ze/bra@a.example", ""),
        ("https://bob:zebra@", ""),
        // Nothing before the `/`, `?` or `#` but a plain host name.
        ("https://medium.com/@name", "medium.com"),
        ("https://a.example/@bob", "a.example"),
        ("https://a.example#@", "a.example"),
        ("https://www.A-1.example/@bob", "a-1.example"),
        ("web+app://a.example/@bob", "a.example"),
        // A "port" may be a password, and the "host" before it a name.
        ("https://bob:12/bra@a.example", ""),
        ("https://bob.smith:12/bra@a.example", ""),
        ("https://a.example:8080/@bob", ""),
        ("https://ze/bra@a.example", ""),
        // Nor when a host follows the last `@`: what looks like one before it may be a name.
        ("https://bob.smith/x@a.example", ""),
        ("https://a.example?to=bob@b.example", ""),
        ("https://zé.bra/x@a.example", ""),
        ("https://ze_x.bra/x@a.example", ""),
        ("ze bra://a.example/@bob", ""),
        ("://a.example/@bob", ""),
    ] {
        outside(&dir, |d| d.entries[0].urls = vec![saved.into()]);
        assert_eq!(summaries(s.handle(c, list(""), now))[0].url, shown, "{saved}");
        for secret in ["bob", "zebra", "ze", "bra"] {
            assert_eq!(titles(s.handle(c, list(secret), now)), [""; 0], "{secret} in {saved}");
        }
    }
    outside(&dir, |d| d.entries[0].urls = vec!["https://bob:zebra@a.example/x".into()]);
    assert_eq!(titles(s.handle(c, list("a.example"), now)), ["A"]);
}

#[test]
fn lists_are_filtered_and_sorted_as_before() {
    let (dir, mut s, _) = service_with("beta");
    outside(&dir, |d| {
        let mut add = |title: &str, f: fn(&mut Entry)| {
            let mut e = Entry::new(title, 1);
            f(&mut e);
            d.entries.push(e);
        };
        add("Gamma", |e| e.email = "Bob@Example.com".into());
        add("alpha", |e| e.group = "Work".into());
        add("Delta", |e| e.urls = vec!["https://one.example".into(), "https://TWO.example".into()]);
    });
    let now = Instant::now();
    let c = cli(&mut s, now);
    let mut found = |q: &str| titles(s.handle(c, list(q), now));
    assert_eq!(found(""), ["alpha", "beta", "Delta", "Gamma"]);
    assert_eq!(found("ALPHA"), ["alpha"]);
    assert_eq!(found("alice"), ["beta"]);
    assert_eq!(found("bob@"), ["Gamma"]);
    assert_eq!(found("wORK"), ["alpha"]);
    assert_eq!(found("two.example"), ["Delta"]);
    // Notes, passwords and 2FA are never searched.
    assert_eq!(found("zebra"), [""; 0]);
}

#[test]
fn windows_are_matched() {
    let (dir, mut s, id) = service_with("A");
    outside(&dir, |d| d.entries[0].rules = vec![exe_rule("game.exe")]);
    let now = Instant::now();
    let w = window(&mut s, now);
    let mut ask = |exe: &str| {
        let r = Request::MatchWindow { exe_path: exe.into(), title: "Play".into() };
        match s.handle(w, r, now).unwrap() {
            Reply::Matches { list, winner } => (list, winner),
            r => panic!("{r:?}"),
        }
    };
    assert_eq!(ask(r"C:\Games\Game.exe"), (vec![(id, 100, true)], Some(id)));
    assert_eq!(ask(r"C:\Games\other.exe"), (vec![], None));
}

// ------------------------------------------------------------ edits

#[test]
fn a_login_from_start_to_finish() {
    let (_dir, mut s) = empty();
    let now = Instant::now();
    let c = s.connect(Role::Cli);
    s.handle(c, create(PW), now).unwrap();
    let id = Uuid::new_v4();
    let after = Fields { password: pw(" s3cret 🙂 "), sequence: Some("{PASSWORD}".into()), ..titled("A") };
    let put = || Request::Put { id, before: None, after: after.clone() };
    assert_eq!(saved(s.handle(c, put(), now)), "added");
    assert_eq!(saved(s.handle(c, put(), now)), "unchanged");
    let Reply::Login { fields, created, modified } = s.handle(c, Request::Get { id }, now).unwrap() else { panic!() };
    assert!(fields == after && created > 1_700_000_000 && modified == created);
    let edit = Request::Put { id, before: Some(fields.clone()), after: Fields { group: "g".into(), ..fields } };
    assert_eq!(saved(s.handle(c, edit, now)), "updated");

    assert!(matches!(s.handle(c, Request::Delete { id }, now), Ok(Reply::Ok)));
    refused(s.handle(c, Request::Delete { id }, now), Code::NotFound);
    refused(s.handle(c, Request::Get { id }, now), Code::NotFound);
}

#[test]
fn two_clients_edit_the_same_login() {
    let (_dir, mut s, id) = service_with("A");
    let now = Instant::now();
    let (a, b) = (window(&mut s, now), cli(&mut s, now));
    let before = fields(s.handle(a, Request::Get { id }, now));
    let put = |after| Request::Put { id, before: Some(before.clone()), after };
    s.handle(a, put(Fields { notes: pw("mine"), ..before.clone() }), now).unwrap();
    s.handle(b, put(Fields { password: pw("new"), ..before.clone() }), now).unwrap();
    let now_there = fields(s.handle(a, Request::Get { id }, now));
    assert_eq!((now_there.notes.as_str(), now_there.password.as_str()), ("mine", "new"));
}

#[test]
fn bad_sequence_or_regex_is_refused() {
    let (dir, mut s, id) = service_with("A");
    let now = Instant::now();
    let c = cli(&mut s, now);
    let before = fields(s.handle(c, Request::Get { id }, now));
    let raw = fs::read(vault(&dir)).unwrap();
    let blank = MatchRule { exe: Some(" ".into()), title: Some("".into()), ..Default::default() };
    let bad = [
        Fields { sequence: Some("{NOPE}".into()), ..before.clone() },
        Fields { sequence: Some("zebra {".into()), ..before.clone() },
        Fields { rules: vec![title_rule("re:(zebra")], ..before.clone() },
        Fields { rules: vec![exe_rule("a.exe"), MatchRule::default()], ..before.clone() },
        Fields { rules: vec![blank], ..before.clone() },
        Fields { rules: vec![title_rule("re: ")], ..before.clone() },
    ];
    for after in bad {
        for (id, before) in [(id, Some(before.clone())), (id, None), (Uuid::new_v4(), None)] {
            refused(s.handle(c, Request::Put { id, before, after: after.clone() }, now), Code::Invalid);
        }
    }
    assert_eq!(fs::read(vault(&dir)).unwrap(), raw);
}

#[test]
fn a_login_with_an_old_broken_rule_can_still_be_edited() {
    let (dir, mut s, id) = service_with("A");
    outside(&dir, |d| {
        d.entries[0].rules = vec![title_rule("re:(")];
        d.entries[0].sequence = Some("{NOPE}".into());
    });
    let now = Instant::now();
    let c = cli(&mut s, now);
    let before = fields(s.handle(c, Request::Get { id }, now));
    let mut put = |after| s.handle(c, Request::Put { id, before: Some(before.clone()), after }, now);
    assert_eq!(saved(put(Fields { notes: pw("n"), ..before.clone() })), "updated");
    let rules = vec![title_rule("re:("), exe_rule("a.exe")];
    assert_eq!(saved(put(Fields { rules, ..before.clone() })), "updated");
    refused(put(Fields { rules: vec![title_rule("re:("), title_rule("re:[")], ..before.clone() }), Code::Invalid);
    refused(put(Fields { sequence: Some("{NOPE2}".into()), ..before.clone() }), Code::Invalid);
    assert_eq!(saved(put(Fields { sequence: None, ..before.clone() })), "updated");
}

// ------------------------------------------------------------ other programs and the file

#[test]
fn changes_by_another_program_show_at_once() {
    let (dir, mut s, id) = service_with("A");
    let now = Instant::now();
    let c = cli(&mut s, now);
    outside(&dir, |d| d.entries.push(Entry::new("B", 1)));
    assert_eq!(titles(s.handle(c, list(""), now)), ["A", "B"]);
    outside(&dir, |d| d.entries[0].notes = "theirs".into());
    assert_eq!(fields(s.handle(c, Request::Get { id }, now)).notes.as_str(), "theirs");
    outside(&dir, |d| d.entries[0].rules = vec![exe_rule("a.exe")]);
    let r = s.handle(c, Request::MatchWindow { exe_path: "a.exe".into(), title: "".into() }, now);
    assert!(matches!(r, Ok(Reply::Matches { winner: Some(w), .. }) if w == id));

    // A write isn't done over a vault nobody here has seen, but the next one goes through.
    outside(&dir, |d| d.entries.push(Entry::new("C", 1)));
    let m = refused(s.handle(c, add("D"), now), Code::ChangedOutside);
    assert!(m.contains("another program") && m.contains("try again"), "{m}");
    s.handle(c, add("D"), now).unwrap();
    assert_eq!(titles(s.handle(c, list(""), now)), ["A", "B", "C", "D"]);
}

#[test]
fn a_replaced_vault_locks_and_blames_nobody() {
    let requests: [fn() -> Request; 5] =
        [|| list(""), || add("B"), || change_password(OTHER_PW), || Request::Delete { id: Uuid::nil() }, || auth(PW)];
    let now = Instant::now();
    for replace in [
        |p: &Path| Store::open(p, PW).unwrap().change_password(OTHER_PW).unwrap(),
        |p: &Path| fs::write(p, "rubbish").unwrap(),
    ] {
        for request in requests {
            let (dir, mut s, _) = service_with("A");
            let (w, c) = (window(&mut s, now), cli(&mut s, now));
            replace(&vault(&dir));
            let raw = fs::read(vault(&dir)).unwrap();
            let m = refused(s.handle(c, request(), now), Code::ChangedOutside);
            assert!(m.contains("replaced") && !m.contains("wrong"), "{m}");
            assert!(!s.unlocked());
            refused(s.handle(w, list(""), now), Code::Locked);
            refused(s.handle(c, list(""), now), Code::NotAllowed);
            assert_eq!(fs::read(vault(&dir)).unwrap(), raw);
        }
    }
    // The window's own password too, although it was right for the vault that was open. The new one works then.
    let (dir, mut s, _) = service_with("A");
    let w = window(&mut s, now);
    Store::open(&vault(&dir), PW).unwrap().change_password(OTHER_PW).unwrap();
    refused(s.handle(w, unlock(PW), now), Code::ChangedOutside);
    refused(s.handle(w, unlock(PW), now), Code::WrongPassword);
    s.handle(w, unlock(OTHER_PW), now).unwrap();
}

#[test]
fn a_missing_file_keeps_what_is_open() {
    let (dir, mut s, id) = service_with("A");
    let now = Instant::now();
    let (w, c) = (window(&mut s, now), cli(&mut s, now));
    let raw = fs::read(vault(&dir)).unwrap();
    fs::remove_file(vault(&dir)).unwrap();
    for r in [add("B"), Request::Delete { id }, change_password(OTHER_PW), unlock(PW)] {
        let m = refused(s.handle(w, r, now), Code::Failed);
        assert!(m.contains("vault.fkv") && m.contains("Recycle Bin") && m.contains("most recent change"), "{m}");
    }
    // The command line can't be told to write anything down: its next command looks for the file first.
    for r in [add("B"), Request::Delete { id }, change_password(OTHER_PW), auth(PW)] {
        let m = refused(s.handle(c, r, now), Code::Failed);
        assert!(m.contains("vault.fkv is gone, so nothing was saved") && m.contains("run the command again"), "{m}");
        assert!(!m.contains("write down") && !m.contains("lock"), "{m}");
    }
    // It can still be looked at, so recent changes can be written down.
    for who in [w, c] {
        assert_eq!(titles(s.handle(who, list(""), now)), ["A"]);
        assert_eq!(fields(s.handle(who, Request::Get { id }, now)).password.as_str(), "zebra-password");
        let r = s.handle(who, Request::MatchWindow { exe_path: "".into(), title: "".into() }, now);
        assert!(matches!(r, Ok(Reply::Matches { .. })));
        assert_eq!(status(s.handle(who, Request::Status, now)), (false, false));
    }
    assert!(s.unlocked() && !vault(&dir).exists());
    fs::write(vault(&dir), raw).unwrap();
    assert_eq!(titles(s.handle(w, list(""), now)), ["A"]);
    assert_eq!(titles(s.handle(c, list(""), now)), ["A"]);
}

#[test]
fn a_file_gone_before_the_password_is_given_is_explained() {
    let (dir, mut s, _) = service_with("A");
    fs::remove_file(vault(&dir)).unwrap();
    let c = s.connect(Role::Cli);
    let m = refused(s.handle(c, auth(PW), Instant::now()), Code::NoVault);
    assert!(m.contains("vault.fkv is gone") && m.contains("run the command again"), "{m}");
}

#[test]
fn an_older_vault_put_back_is_announced_once() {
    let requests: [fn() -> Request; 4] = [|| list(""), || add("C"), || auth(PW), || change_password(OTHER_PW)];
    let now = Instant::now();
    for request in requests {
        let (dir, mut s, _) = service_with("A");
        let c = cli(&mut s, now);
        s.handle(c, add("B"), now).unwrap();
        s.handle(c, add("newest"), now).unwrap();
        fs::remove_file(vault(&dir)).unwrap();
        // Only reading notices that it's gone, and that's enough.
        assert_eq!(titles(s.handle(c, list(""), now)), ["A", "B", "newest"]);

        // The backup lacks the last save.
        let old = fs::read(dir.path().join("vault.bak")).unwrap();
        fs::write(vault(&dir), &old).unwrap();
        let m = refused(s.handle(c, request(), now), Code::ChangedOutside);
        assert!(m.contains("isn't the version") && m.contains("check"), "{m}");
        assert_eq!(fs::read(vault(&dir)).unwrap(), old);
        // From here on another program's change is just that.
        outside(&dir, |d| d.entries.push(Entry::new("C", 1)));
        assert_eq!(titles(s.handle(c, list(""), now)), ["A", "B", "C"]);
        s.handle(c, add("D"), now).unwrap();
        assert_eq!(titles(s.handle(c, list(""), now)), ["A", "B", "C", "D"]);
    }
}

#[test]
fn a_missing_vault_seen_by_status_counts_too_and_the_same_one_back_is_no_news() {
    let (dir, mut s, _) = service_with("A");
    let now = Instant::now();
    let w = window(&mut s, now);
    s.handle(w, add("B"), now).unwrap();
    let raw = fs::read(vault(&dir)).unwrap();
    let gone = |s: &mut Service| {
        fs::remove_file(vault(&dir)).unwrap();
        assert_eq!(status(s.handle(w, Request::Status, now)), (false, false));
    };
    for request in [list(""), add("C")] {
        gone(&mut s);
        fs::write(vault(&dir), &raw).unwrap();
        s.handle(w, request, now).unwrap();
        // It's over: this is an ordinary change by another program again.
        fs::write(vault(&dir), &raw).unwrap();
        assert_eq!(titles(s.handle(w, list(""), now)), ["A", "B"]);
    }
    s.handle(w, add("C"), now).unwrap();
    gone(&mut s);
    fs::write(vault(&dir), &raw).unwrap();
    refused(s.handle(w, list(""), now), Code::ChangedOutside);
    // Locking ends it as well.
    gone(&mut s);
    s.lock();
    fs::write(vault(&dir), &raw).unwrap();
    s.handle(w, unlock(PW), now).unwrap();
    outside(&dir, |d| d.entries.push(Entry::new("D", 1)));
    assert_eq!(titles(s.handle(w, list(""), now)), ["A", "B", "D"]);
}

#[test]
fn an_open_vault_is_never_reported_as_lost_settings() {
    // Restarting, as that message advises, would throw away the last copy.
    let (dir, _, _) = service_with("A");
    fs::write(dir.path().join("config.json"), "damaged").unwrap();
    let mut s = Service::with_kdf(dir.path().into(), Config::load(dir.path()), FAST);
    let now = Instant::now();
    let (w, c) = (window(&mut s, now), cli(&mut s, now));
    let raw = fs::read(vault(&dir)).unwrap();
    fs::remove_file(vault(&dir)).unwrap();
    assert!(matches!(s.handle(w, Request::Status, now).unwrap(),
        Reply::Status { exists: false, locked: false, vault: v, .. } if v == vault(&dir)));
    for (who, r, code) in [(w, create(PW), Code::Invalid), (w, unlock(PW), Code::Failed), (c, auth(PW), Code::Failed)] {
        let m = refused(s.handle(who, r, now), code);
        assert!(m.contains("vault.fkv is gone") && !m.contains("Restart"), "{m}");
    }
    fs::write(vault(&dir), raw).unwrap();
    assert_eq!(titles(s.handle(w, list(""), now)), ["A"]);
}

#[test]
fn a_file_held_for_a_moment_is_read_from_memory() {
    let (dir, mut s, id) = service_with("A");
    let now = Instant::now();
    let c = cli(&mut s, now);
    let held = OpenOptions::new().read(true).share_mode(0).open(vault(&dir)).unwrap();
    assert_eq!(titles(s.handle(c, list(""), now)), ["A"]);
    s.handle(c, Request::Get { id }, now).unwrap();
    s.handle(c, auth(PW), now).unwrap();
    let m = refused(s.handle(c, add("B"), now), Code::Failed);
    assert!(m.contains("vault.fkv"), "{m}");
    drop(held);
    s.handle(c, add("B"), now).unwrap();
}

// ------------------------------------------------------------ import

#[test]
fn an_export_is_imported_and_left_alone() {
    let (dir, mut s, _) = service_with("A");
    let now = Instant::now();
    let c = cli(&mut s, now);
    let file = dir.path().join("Export.CSV");
    let import = || Request::Import { file: file.clone(), include_trash: false };
    let rows = "type,name,username,password,totp,vault,modifyTime\n\
        login,X,u,zebra1,,V,5\nlogin,Y,u,zebra2,,V,5\nnote,N,,,,V,5\n";
    fs::write(&file, rows).unwrap();
    let mut counts = || match s.handle(c, import(), now).unwrap() {
        Reply::Imported { found, added, updated, unchanged, kept, skipped_trashed, skipped_other } => {
            assert_eq!((skipped_trashed, skipped_other), (0, vec![("note".to_string(), 1)]));
            (found, added, updated, unchanged, kept)
        }
        r => panic!("{r:?}"),
    };
    assert_eq!(counts(), (2, 2, 0, 0, 0));
    assert_eq!(counts(), (2, 0, 0, 2, 0));
    // Older than what's here, with another password: not taken, and said so.
    fs::write(&file, rows.replace("zebra1", "zebra0")).unwrap();
    assert_eq!(counts(), (2, 0, 0, 1, 1));
    assert!(file.exists());
    assert_eq!(titles(s.handle(c, list(""), now)), ["A", "X", "Y"]);
}

#[test]
fn an_import_that_cant_be_read_says_why() {
    let (dir, mut s, _) = service_with("A");
    let now = Instant::now();
    let c = cli(&mut s, now);
    let mut import =
        |file: PathBuf, code| refused(s.handle(c, Request::Import { file, include_trash: true }, now), code);
    for relative in ["export.csv", r"\export.csv", r"C:export.csv", ""] {
        assert!(import(relative.into(), Code::Invalid).contains("full path"));
    }
    // Reading one of these may never end.
    for device in [
        r"\\.\pipe\ferrokey-none",
        r"//./pipe/ferrokey-none",
        r"\\?\pipe\ferrokey-none",
        r"//?/pipe/ferrokey-none",
        r"\\.\C:\export.csv",
        r"\\?\GLOBALROOT\Device\NamedPipe\ferrokey-none",
        r"\\localhost\pipe\ferrokey-none",
        r"\\localhost\PIPE\ferrokey-none",
        r"\\localhost\ipc$\ferrokey-none",
        r"\\?\UNC\localhost\pipe\ferrokey-none",
        r"\\.\CON",
    ] {
        assert!(import(device.into(), Code::Invalid).contains("drive or a network share"), "{device}");
    }
    assert!(import(dir.path().join("none.csv"), Code::Failed).contains("none.csv"));
    import(dir.path().into(), Code::Failed);

    // Sparse, so it takes no room.
    let big = dir.path().join("big.csv");
    File::create(&big).unwrap().set_len(512 * 1024 * 1024 + 1).unwrap();
    assert!(import(big, Code::Invalid).contains("512 MiB"));

    let bad = dir.path().join("bad.json");
    fs::write(&bad, r#"{"vaults": zebra}"#).unwrap();
    import(bad, Code::Invalid);
}

// ------------------------------------------------------------ messages

#[test]
fn debug_output_holds_no_secrets() {
    let f = || Fields { password: pw("zebra"), notes: pw("zebra"), username: "zebra".into(), ..titled("zebra") };
    let all = [
        create("zebra"),
        auth("zebra"),
        unlock("zebra"),
        change_password("zebra"),
        list("zebra"),
        Request::Put { id: Uuid::nil(), before: Some(f()), after: f() },
        Request::MatchWindow { exe_path: "zebra".into(), title: "zebra".into() },
    ];
    let mut shown: Vec<String> = all.into_iter().map(|r| format!("{:?}", Envelope { id: 1, body: r })).collect();
    shown.push(format!("{:?}", Reply::Login { fields: f(), created: 1, modified: 1 }));
    for s in &shown {
        assert!(!s.contains("zebra"), "{s}");
    }
    assert!(shown[5].contains("Put") && shown[7].contains("Login"));
}

#[test]
fn messages_survive_the_trip() {
    let all = [
        Request::Status,
        create(PW),
        Request::Lock,
        list("a\nb"),
        Request::Put {
            id: Uuid::nil(),
            before: None,
            after: Fields { notes: pw("line\nline\u{2028}"), ..titled("A") },
        },
        Request::Import { file: r"C:\ü\x.zip".into(), include_trash: true },
    ];
    for body in all {
        let line = proto::to_line(&Envelope { id: 7, body }).unwrap();
        assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1);
        let back: Envelope<Request> = serde_json::from_slice(&line).unwrap();
        assert_eq!((back.id, proto::to_line(&back).unwrap()), (7, line));
    }
}

/// `x` for ever, counting how much of it was taken.
struct Endless<'a>(&'a Cell<usize>);

impl Read for Endless<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        buf.fill(b'x');
        self.0.set(self.0.get() + buf.len());
        Ok(buf.len())
    }
}

#[test]
fn lines_are_read_up_to_the_limit() {
    let read_all = |text: &[u8], max| {
        let mut r = proto::Reader::new(text);
        let mut lines = Vec::new();
        while let Some(line) = proto::read_line(&mut r, max)? {
            lines.push(line.to_vec());
        }
        io::Result::Ok(lines)
    };
    let long = vec![b'y'; 100_000];
    let text = [b"one\n\ntwo\r\n", &long[..], b"\nlast"].concat();
    assert_eq!(read_all(&text, 100_000).unwrap(), [b"one", &b""[..], b"two\r", &long, b"last"]);
    assert_eq!(read_all(&text, 99_999).unwrap_err().kind(), io::ErrorKind::InvalidData);

    let taken = Cell::new(0);
    assert!(proto::read_line(&mut proto::Reader::new(Endless(&taken)), MAX_LINE).is_err());
    assert!(taken.get() < MAX_LINE + 64 * 1024);
}

// ------------------------------------------------------------ connections

#[test]
fn a_whole_conversation_over_one_connection() {
    let (_dir, s, id) = service_with("A");
    let h = spawn(s);
    let r = talk(&h, Role::Cli, vec![list(""), auth(PW), list(""), Request::Get { id }, Request::Status]);
    refused(r[0].as_ref().map(|_| Reply::Ok).map_err(Clone::clone), Code::NotAllowed);
    assert!(matches!(&r[2], Ok(Reply::List(all)) if all.len() == 1));
    assert!(matches!(&r[3], Ok(Reply::Login { fields, .. }) if fields.password.as_str() == "zebra-password"));
    assert!(!h.unlocked());
    // The next connection has to say the password again.
    refused(ask(&h, Role::Cli, list("")), Code::NotAllowed);

    // By the time the answer is there, unlocked() agrees.
    ask(&h, Role::Window, unlock(PW)).unwrap();
    assert!(h.unlocked());
    h.lock();
    assert_eq!(status(ask(&h, Role::Window, Request::Status)), (true, true));
    assert!(!h.unlocked());
}

#[test]
fn rubbish_and_early_disconnects_are_survived() {
    let (_dir, s, _) = service_with("A");
    let h = spawn(s);
    let mut out = Vec::new();
    h.serve(&b"not json\n{\"id\":1,\"bo"[..], &mut out, Role::Cli);
    let all = replies(&out);
    assert!(all.iter().all(|e| e.id == 0));
    refused(all.into_iter().next().unwrap().body, Code::Invalid);

    // Rubbish that contains something secret isn't repeated, and the conversation goes on.
    let mut out = Vec::new();
    let lines = b"{\"id\":1,\"body\":{\"zebra\":1}}\n{\"id\":2,\"body\":{\"Auth\":{\"password\":[\"zebra\"]}}}\n\xff\n\
        {\"id\":4,\"body\":\"Status\"}\n";
    h.serve(&lines[..], &mut out, Role::Cli);
    let all = replies(&out);
    assert!(all.iter().map(|e| e.id).eq([0, 0, 0, 4]));
    assert!(all.into_iter().take(3).all(|e| !refused(e.body, Code::Invalid).is_empty()));

    let huge = vec![b'x'; 2 * 1024 * 1024];
    let mut out = Vec::new();
    h.serve(&huge[..], &mut out, Role::Cli);
    // It ends the connection, so what follows isn't taken for a request.
    let mut out2 = Vec::new();
    h.serve(&[&huge[..], b"\n{\"id\":1,\"body\":\"Status\"}\n"].concat()[..], &mut out2, Role::Cli);
    assert_eq!(out, out2);
    let m = refused(replies(&out).pop().unwrap().body, Code::Invalid);
    assert!(m.contains("1 MiB"), "{m}");
    assert!(matches!(ask(&h, Role::Window, Request::Status), Ok(Reply::Status { exists: true, .. })));
}

#[test]
fn a_slow_client_does_not_block_others() {
    let (_dir, s, _) = service_with("A");
    let h = spawn(s);
    let (from_client, mut to_service) = io::pipe().unwrap();
    let (from_service, to_client) = io::pipe().unwrap();
    let slow = std::thread::spawn({
        let h = h.clone();
        move || h.serve(BufReader::new(from_client), to_client, Role::Cli)
    });
    // It has the vault open, and is halfway through its next request.
    to_service.write_all(&proto::to_line(&Envelope { id: 1, body: auth(PW) }).unwrap()).unwrap();
    let mut answers = BufReader::new(from_service);
    let mut line = String::new();
    answers.read_line(&mut line).unwrap();
    to_service.write_all(b"{\"id\":2,").unwrap();
    for _ in 0..3 {
        assert!(matches!(&talk(&h, Role::Cli, vec![auth(PW), list("")])[1], Ok(Reply::List(_))));
    }
    to_service.write_all(b"\"body\":{\"List\":{\"query\":\"\"}}}\n").unwrap();
    line.clear();
    answers.read_line(&mut line).unwrap();
    assert!(matches!(replies(line.as_bytes())[0].body, Ok(Reply::List(_))));
    drop(to_service);
    slow.join().unwrap();
}
