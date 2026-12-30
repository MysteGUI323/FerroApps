# Ferrokey rebuild, stage 1: core and tray service

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A new Ferrokey core and tray service that alone owns the vault, with a command line that works through it, usable on a copy of the vault.

**Architecture:** `ferrokey-core` holds the rules and touches no files. `ferrokey-service` owns the open vault on one thread and answers typed requests. `ferrokey-os` holds the Windows calls. `ferrokey-gui.exe` runs the service in the tray, and `ferrokey.exe` asks it over a named pipe.

**Tech Stack:** Rust 2024; argon2 0.6, chacha20poly1305 0.11, serde, totp-rs 5, clap 4, windows 0.101, tray-icon 0.28, enigo 0.6.

**Spec:** `Ferrokey/docs/superpowers/specs/2026-12-30-ferrokey-rebuild-design.md`

## Global Constraints

- All paths below are relative to `Ferrokey/next/` unless they start with `Ferrokey/`. Work on branch `ferrokey-rebuild`.
- Never write to `Ferrokey/bin`, `Ferrokey/extension`, `Ferrokey/src`, `%APPDATA%\ferrokey`, or the registry. Never stop the running `ferrokey-gui.exe` or `ferrokey-host.exe` in `Ferrokey/bin`.
- Tests use temporary folders and made-up logins only.
- File format is `FKV1`, byte-compatible with `Ferrokey/src/vault.rs`: default KDF 64 MiB / 3 / 4; refuse m_cost > 2 GiB (2*1024*1024 KiB), t_cost > 50, p_cost 0 or > 64.
- `trial` is a default Cargo feature of `ferrokey-service`. In a trial build the data folder is `%APPDATA%\ferrokey-trial` and every pipe and mutex name starts with `ferrokey-trial`.
- Use the dependency versions in `Ferrokey/Cargo.toml`. New ones allowed: `thiserror = "2"`, and `tempfile = "3"` for tests.
- Secrets are held in `Zeroizing` or wiped on drop, and never appear in `Debug` output, logs or lists.
- Release profile: `strip = true, lto = true, codegen-units = 1`. Don't set `panic = "abort"`: the service catches panics.
- "Port X" means: same behaviour as the named old code, in the new file, with its tests. The old file stays.
- Commit after each task: `Ferrokey rebuild: <what>`, adding only `Ferrokey/next`.

## Review Focus

1. The vault file is replaced while it's open here (old Ferrokey, a restored backup): nothing is overwritten, the new contents are loaded, and you're told. → Task 6
2. A save fails (disk full, file held by a backup program): the login list goes back to what's on disk, and the old file still opens. → Task 6
3. A login is edited here while it changes elsewhere: only the fields you changed are written. → Task 3
4. Master passwords and logins with emoji, accents or spaces at the ends survive unchanged. → Tasks 2 and 10
5. A client disconnects halfway, or sends rubbish or a huge line: the service keeps answering others. → Task 7

## Files

| File | Responsibility |
|---|---|
| `Cargo.toml`, `.cargo/config.toml`, `.gitignore` | workspace, static C runtime, `/target` |
| `crates/ferrokey-core/src/entry.rs` | `Entry`, `MatchRule`, `VaultData`, `Deleted` |
| `…/core/src/{password,sequence,totp}.rs` | generator, auto-type sequences and plans, 2FA codes |
| `…/core/src/vault.rs` | sealing and opening `FKV1` bytes |
| `…/core/src/{edit,merge}.rs` | changing one login; merging two copies |
| `…/core/src/{site,window}.rs` | which logins belong to a site / a program |
| `…/core/src/import/{mod,protonpass}.rs` | Proton Pass |
| `crates/ferrokey-service/src/{identity,config}.rs` | names and folders; settings |
| `…/service/src/store.rs` | the vault file on disk |
| `…/service/src/{proto,service,server}.rs` | messages; the owner; serving one connection |
| `crates/ferrokey-os/src/{pipe,window,typing,tray}.rs` | Windows calls |
| `crates/ferrokey-app/src/main.rs` | `ferrokey-gui.exe` |
| `crates/ferrokey-cli/src/{main,client,prompt}.rs` | `ferrokey.exe` |

---

### Task 1: Workspace and core basics

**Files:** Create the workspace files, `core/src/{lib,entry,password,sequence,totp}.rs`.

**Interfaces – Produces:**
```rust
// entry.rs
pub struct Entry { /* every field of the old Entry, same serde names */ pub extra: serde_json::Map<String, Value> /* #[serde(flatten)] */ }
impl Entry {
    pub fn new(title: impl Into<String>, now: i64) -> Self;
    pub fn touch(&mut self, now: i64);          // modified = max(now, modified + 1)
    pub fn login_name(&self) -> &str;           // username, else email
    pub fn sequence(&self) -> &str;             // own, else DEFAULT_SEQUENCE
}
pub struct MatchRule { pub exe: Option<String>, pub title: Option<String> }  // Display as before
pub struct Deleted { pub id: Uuid, pub time: i64 }
pub struct VaultData { pub entries: Vec<Entry>, pub deleted: Vec<Deleted>, pub(crate) old_keys: Vec<Zeroizing<String>>, pub extra: Map<String, Value> }
impl VaultData { pub fn remove(&mut self, id: Uuid, now: i64) -> bool; pub fn get(&self, id: Uuid) -> Option<&Entry>; pub fn same_contents(&self, o: &Self) -> bool }
// password.rs
pub fn generate(len: usize, symbols: bool) -> Result<String, GenerateError>;  // 8..=256
// sequence.rs
pub fn parse(seq: &str) -> Result<Vec<Token>, SequenceError>;
pub enum Action { Type(Zeroizing<String>), Key(KeyName), ClearField, Delay(u64) }
pub fn plan(e: &Entry, now: i64) -> Result<Vec<Action>, SequenceError>;  // uses e.sequence()
// totp.rs
pub fn code_at(spec: &str, unix: i64) -> Result<String, TotpError>;      // otpauth:// or base32
```
`Entry`'s `Debug` prints only `id` and `title`.

- [ ] **Step 1: Write failing tests.** Port the tests in `Ferrokey/src/{lib,sequence,autotype}.rs`, and add:
```rust
#[test] fn unknown_fields_survive() {
    let json = r#"{"entries":[{"id":"11111111-2222-4333-8444-555555555555","title":"A","colour":"red"}],"theme":7}"#;
    let d: VaultData = serde_json::from_str(json).unwrap();
    let back: Value = serde_json::to_value(&d).unwrap();
    assert_eq!(back["entries"][0]["colour"], "red");
    assert_eq!(back["theme"], 7);
}
#[test] fn touch_moves_forward_when_the_clock_goes_back() {
    let mut e = Entry::new("A", 1000);
    e.touch(500);
    assert_eq!(e.modified, 1001);
}
#[test] fn debug_hides_secrets() {
    let mut e = Entry::new("A", 0);
    e.password = "s3cret".into(); e.totp = "JBSWY3DPEHPK3PXP".into(); e.notes = "pin 1234".into();
    let s = format!("{e:?}");
    assert!(!s.contains("s3cret") && !s.contains("JBSW") && !s.contains("1234"));
}
#[test] fn rfc6238_vector() {
    assert_eq!(code_at("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 59).unwrap(), "287082");
}
```
- [ ] **Step 2:** `cargo test -p ferrokey-core` → fails to compile (missing items).
- [ ] **Step 3: Implement.** Keep `Entry`'s field order and `skip_serializing_if` rules from `Ferrokey/src/{entry,vault}.rs`. Wipe the same fields on drop. Core code never reads the clock; callers pass `now`.
- [ ] **Step 4:** `cargo test -p ferrokey-core` → all pass.
- [ ] **Step 5: Commit** `Ferrokey rebuild: workspace and core basics`.

### Task 2: Vault format

**Files:** Create `core/src/vault.rs`, `core/tests/data/test.fkv` (copy of `Ferrokey/android/app/src/test/resources/test.fkv`), `core/tests/format.rs`.

**Interfaces – Produces:**
```rust
pub struct KdfParams { pub m_cost: u32, pub t_cost: u32, pub p_cost: u32 }   // Default = 65536/3/4
pub struct OpenVault { pub data: VaultData, /* key, salt, kdf private */ }
impl OpenVault {
    pub fn create(password: &str, kdf: KdfParams) -> Result<Self, VaultError>;
    pub fn open(raw: &[u8], password: &str) -> Result<Self, VaultError>;
    pub fn reopen(&self, raw: &[u8]) -> Result<Self, VaultError>;            // same key, new bytes
    pub fn verify_password(&self, password: &str) -> Result<bool, VaultError>;
    pub fn seal(&self) -> Result<Vec<u8>, VaultError>;                       // fresh nonce every time
    pub fn change_password(&mut self, new: &str) -> Result<(), VaultError>;  // keeps the last 3 old keys
    pub fn open_other(&self, raw: &[u8]) -> Result<Option<(VaultData, bool)>, VaultError>;
}
pub enum VaultError { NotAVault, UnsupportedVersion(u8), UnsafeSettings, WrongPassword, Unreadable, Crypto }
```
`WrongPassword` reads "wrong master password, or the vault file is damaged".

- [ ] **Step 1: Write failing tests.** Port `roundtrip_and_wrong_password` and the key half of `change_password_works` from `Ferrokey/src/vault.rs`, on bytes instead of files. Add:
```rust
const RAW: &[u8] = include_bytes!("data/test.fkv");
#[test] fn opens_a_vault_made_by_the_old_app() {
    let v = OpenVault::open(RAW, "correct horse battery").unwrap();
    let e = &v.data.entries[0];
    assert_eq!((e.title.as_str(), e.username.as_str(), e.password.as_str()), ("Discord", "alice", "s3cret"));
    assert_eq!(e.urls, ["https://discord.com/login"]);
    assert_eq!(&v.seal().unwrap()[..33], &RAW[..33]);   // same header up to the nonce
}
#[test] fn unusual_master_passwords() {
    for pw in ["pässwörd 🔑 ñ", "  spaces kept  "] {
        let raw = OpenVault::create(pw, FAST).unwrap().seal().unwrap();
        assert!(OpenVault::open(&raw, pw).is_ok());
        assert!(matches!(OpenVault::open(&raw, pw.trim_end()), Err(VaultError::WrongPassword)) || pw.trim_end() == pw);
    }
}
#[test] fn every_cut_off_file_is_an_error() {
    for n in 0..RAW.len().min(80) { assert!(OpenVault::open(&RAW[..n], "x").is_err()); }
}
```
- [ ] **Step 2:** `cargo test -p ferrokey-core --test format` → fails to compile.
- [ ] **Step 3: Implement.** Check the KDF limits before deriving. The 57-byte header is the AAD.
- [ ] **Step 4:** Same command → all pass.
- [ ] **Step 5: Commit** `Ferrokey rebuild: vault format`.

### Task 3: Editing and merging

**Files:** Create `core/src/edit.rs`, `core/src/merge.rs`.

**Interfaces – Produces:**
```rust
// edit.rs
pub struct Fields { pub title: String, pub username: String, pub email: String, pub password: Zeroizing<String>,
    pub urls: Vec<String>, pub notes: Zeroizing<String>, pub totp: Zeroizing<String>, pub group: String,
    pub rules: Vec<MatchRule>, pub sequence: Option<String> }      // Clone, Default, PartialEq, Serialize, Deserialize; no Debug
impl From<&Entry> for Fields;
pub enum Put { Added, Updated, Unchanged }
pub fn put(data: &mut VaultData, id: Uuid, before: Option<&Fields>, after: &Fields, now: i64) -> Put;
// merge.rs
pub struct Report { pub from_phone: usize, pub to_phone: usize, pub conflicts: usize }
pub fn merge(pc: &mut VaultData, phone: &VaultData, last_sync: Option<i64>, now: i64) -> Report;
```
`put` rules: blank title becomes `(untitled)`; title, username, email, group, totp and URLs are trimmed, and empty URLs dropped; password and notes are never trimmed; a sequence that is blank or the default becomes `None`. If the login was deleted meanwhile, it's added again whole and its deletion mark removed.

- [ ] **Step 1: Write failing tests.** Port the first five tests of `Ferrokey/src/sync.rs` (the sixth, `apply_after…`, belongs to stage 4). Add:
```rust
#[test] fn only_changed_fields_are_written() {
    let (mut d, id) = one_login();                       // username "alice", password "old", notes ""
    let before = Fields::from(d.get(id).unwrap());
    d.entries[0].password = "from browser".into();       // changed elsewhere meanwhile
    let after = Fields { notes: "mine".to_string().into(), ..before.clone() };
    assert!(matches!(put(&mut d, id, Some(&before), &after, 50), Put::Updated));
    let e = d.get(id).unwrap();
    assert_eq!((e.password.as_str(), e.notes.as_str()), ("from browser", "mine"));
}
#[test] fn saving_without_changes_changes_nothing()      // Put::Unchanged and `modified` stays the same
#[test] fn editing_a_deleted_login_brings_it_back()      // entry present, `deleted` empty
#[test] fn passwords_keep_their_spaces()                 // " pw " stays " pw ", title " A " becomes "A"
```
- [ ] **Step 2:** `cargo test -p ferrokey-core` → the new tests fail to compile.
- [ ] **Step 3: Implement** both files.
- [ ] **Step 4:** Same command → all pass.
- [ ] **Step 5: Commit** `Ferrokey rebuild: editing and merging logins`.

### Task 4: Matching sites and programs

**Files:** Create `core/src/site.rs`, `core/src/window.rs`.

**Interfaces – Produces:**
```rust
// site.rs, ported from Ferrokey/src/browser.rs, with indexes replaced by ids
pub fn page_host(url: &str) -> Option<String>;
pub fn registrable_domain(host: &str) -> String;
pub fn url_score(e: &Entry, page_url: &str) -> u32;                       // 100 / 60 / 0
pub fn for_url(entries: &[Entry], page_url: &str) -> Vec<Uuid>;           // best first
pub enum LoginState { New, Changed(Uuid), Same(Uuid) }
pub fn login_state(d: &VaultData, url: &str, username: &str, password: &str) -> LoginState;
pub enum Upsert { Added(Uuid), Updated(Uuid), Unchanged(Uuid) }
pub fn upsert(d: &mut VaultData, url: &str, username: &str, password: &str, new_id: Uuid, now: i64) -> Option<Upsert>;
pub fn undo_added(d: &mut VaultData, id: Uuid, now: i64) -> bool;
// window.rs, ported from Ferrokey/src/matcher.rs and `suggested_rule`/`BROWSERS` in daemon.rs
pub struct WindowInfo { pub title: String, pub exe_path: String }         // exe_name()
pub struct Candidate { pub id: Uuid, pub score: u32, pub explicit: bool }
pub fn candidates(entries: &[Entry], w: &WindowInfo) -> Vec<Candidate>;
pub fn clear_winner(c: &[Candidate]) -> Option<Uuid>;
pub fn suggested_rule(w: &WindowInfo) -> Option<MatchRule>;
```

- [ ] **Step 1: Write failing tests.** Port every test in `browser.rs` and `matcher.rs`. Add one safety table so the rules are pinned in one place for the phone later, `core/tests/sites.rs`:
```rust
// saved URL, page URL, score
const CASES: &[(&str, &str, u32)] = &[
    ("https://github.com/login", "https://github.com/x", 100),
    ("https://accounts.google.com", "https://mail.google.com", 60),
    ("https://github.com", "https://github.com.evil.test", 0),
    ("https://github.com", "https://evil.test/?u=https://github.com", 0),
    ("https://github.com", "https://github.com@evil.test/", 0),
    ("https://bank.com", "http://bank.com", 0),
    ("https://alice.github.io", "https://bob.github.io", 0),
    ("https://a.com.ph", "https://b.com.ph", 0),
    ("github.com/login", "https://github.com", 100),
    ("https://github.com", "file:///github.com", 0),
];
```
- [ ] **Step 2:** `cargo test -p ferrokey-core` → fails to compile.
- [ ] **Step 3: Implement.** `window.rs` uses `site::page_host` instead of a second host parser, keeping the rule that a host needs a dot.
- [ ] **Step 4:** Same command → all pass.
- [ ] **Step 5: Commit** `Ferrokey rebuild: matching sites and programs`.

### Task 5: Proton Pass import

**Files:** Create `core/src/import/mod.rs`, `core/src/import/protonpass.rs`.

**Interfaces – Produces:**
```rust
pub struct ImportReport { pub entries: Vec<Entry>, pub skipped_trashed: usize, pub skipped_other: Vec<(String, usize)> }
pub fn protonpass::parse(name: &str, bytes: &[u8], include_trash: bool, now: i64) -> Result<ImportReport, ImportError>; // zip, json or csv
pub struct MergeStats { pub added: usize, pub updated: usize }
pub fn merge(d: &mut VaultData, incoming: Vec<Entry>, now: i64) -> MergeStats;
```

- [ ] **Step 1: Write failing tests.** Port the tests in `Ferrokey/src/import/`. Add `zip_import`: build a ZIP in memory holding `Proton Pass/data.json` with the sample JSON, and expect the same two logins as `json_import`.
- [ ] **Step 2:** `cargo test -p ferrokey-core import` → fails to compile.
- [ ] **Step 3: Implement,** working on bytes so the core stays free of file access. Keep the PGP help text.
- [ ] **Step 4:** Same command → all pass. Then `cargo tree -p ferrokey-core -e normal` lists no `windows`, `eframe` or `dirs` crate.
- [ ] **Step 5: Commit** `Ferrokey rebuild: Proton Pass import`.

### Task 6: The vault file

**Files:** Create `service/src/{lib,identity,config,store}.rs`.

**Interfaces – Produces:**
```rust
// identity.rs
pub const TRIAL: bool = cfg!(feature = "trial");
pub fn data_dir() -> Option<PathBuf>;     // debug builds: FERROKEY_TEST_DIR wins
pub fn pipe_name() -> String;             // "ferrokey-trial-<user>"; with FERROKEY_TEST_DIR, plus a hash of it
pub fn mutex_name() -> String;            // same suffix rule
// config.rs: old Config fields and JSON names; unknown fields kept; `load(dir)`, `save(&self, dir)`; written via temp file + rename
// store.rs
pub struct Store { /* path, OpenVault, hash of the file as last read or written */ }
impl Store {
    pub fn create(path: &Path, password: &str, kdf: KdfParams) -> Result<Self, StoreError>;   // refuses an existing file
    pub fn open(path: &Path, password: &str) -> Result<Self, StoreError>;
    pub fn data(&self) -> &VaultData;
    pub fn change<R>(&mut self, f: impl FnOnce(&mut VaultData) -> R) -> Result<R, StoreError>;
    pub fn refresh(&mut self) -> Result<bool, StoreError>;     // re-reads if the file changed
    pub fn change_password(&mut self, new: &str) -> Result<(), StoreError>;   // removes the .bak
    pub fn verify_password(&self, pw: &str) -> Result<bool, StoreError>;
}
pub enum StoreError { Missing(PathBuf), Exists(PathBuf), ChangedOutside, Vault(VaultError), Io(io::Error) }
```
`change` is the only way to alter the data. No difference afterwards means no write. On any error the data goes back to what it was before. Trial defaults: hotkey `ctrl+alt+shift+a`, `phone_sync` false.

- [ ] **Step 1: Write failing tests** in `store.rs`, using `tempfile` and a fast KDF:
```rust
#[test] fn change_is_saved_and_backed_up()       // reopen shows the login; `.bak` opens and lacks it; no `.tmp` left
#[test] fn unchanged_data_is_not_written()       // file bytes identical after change(|_| ())
#[test] fn failed_save_changes_nothing() {
    // Make the temp path unusable: a folder named vault.tmp.
    let (dir, mut s) = store_with("A");
    std::fs::create_dir(dir.path().join("vault.tmp")).unwrap();
    let before = std::fs::read(dir.path().join("vault.fkv")).unwrap();
    assert!(matches!(s.change(|d| d.entries.clear()), Err(StoreError::Io(_))));
    assert_eq!(s.data().entries.len(), 1);
    assert_eq!(std::fs::read(dir.path().join("vault.fkv")).unwrap(), before);
}
#[test] fn file_changed_by_another_program_is_not_overwritten() {
    let (dir, mut a) = store_with("A");
    let mut b = Store::open(&dir.path().join("vault.fkv"), PW).unwrap();
    b.change(|d| d.entries.push(Entry::new("B", 1))).unwrap();
    assert!(matches!(a.change(|d| d.entries.clear()), Err(StoreError::ChangedOutside)));
    assert_eq!(titles(a.data()), ["A", "B"]);     // reloaded, nothing lost
}
#[test] fn password_change_retires_the_old_one() // old password fails on vault.fkv; no .bak left
#[test] fn trial_never_uses_the_real_folder()    // with `trial`, data_dir() ends in "ferrokey-trial" and pipe_name() starts with "ferrokey-trial"
```
- [ ] **Step 2:** `cargo test -p ferrokey-service` → fails to compile.
- [ ] **Step 3: Implement.** Save order: seal, write `vault.tmp`, `sync_all`, check the current file's hash, copy the current file to `.bak`, rename over it.
- [ ] **Step 4:** Same command → all pass.
- [ ] **Step 5: Commit** `Ferrokey rebuild: safe vault file`.

### Task 7: The service

**Files:** Create `service/src/{proto,service,server}.rs`.

**Interfaces – Produces:**
```rust
// proto.rs – one JSON object per line, at most 1 MiB
pub struct Envelope<T> { pub id: u64, pub body: T }
pub enum Request {
    Status, Create { password }, Auth { password }, Unlock { password }, Lock,
    List { query: String }, Get { id: Uuid }, Put { id: Uuid, before: Option<Fields>, after: Fields }, Delete { id: Uuid },
    Import { file: PathBuf, include_trash: bool }, MatchWindow { exe_path: String, title: String },
    ChangePassword { new },
}   // passwords are Zeroizing<String>
pub enum Reply {
    Ok, Status { exists: bool, locked: bool, vault: PathBuf }, List(Vec<Summary>), Login { fields: Fields, created: i64, modified: i64 },
    Saved { id: Uuid, change: String /* added | updated | unchanged */ },
    Imported { found: usize, added: usize, updated: usize, skipped_trashed: usize, skipped_other: Vec<(String, usize)> },
    Matches { list: Vec<(Uuid, u32, bool)>, winner: Option<Uuid> },
}
pub struct Summary { pub id: Uuid, pub title: String, pub login_name: String, pub group: String, pub url: String, pub rules: Vec<MatchRule>, pub has_totp: bool }
pub enum Code { Locked, NotAllowed, WrongPassword, NoVault, NotFound, Invalid, ChangedOutside, Failed }
pub struct Failure { pub code: Code, pub message: String }
pub type Response = Result<Reply, Failure>;
// service.rs
pub enum Role { Window, Cli }
pub struct ClientId(u64);
impl Service {
    pub fn new(dir: PathBuf, cfg: Config) -> Self;              // `with_kdf` for tests
    pub fn connect(&mut self, role: Role) -> ClientId;
    pub fn disconnect(&mut self, c: ClientId);
    pub fn handle(&mut self, c: ClientId, req: Request, now: Instant) -> Response;
    pub fn tick(&mut self, now: Instant);                       // auto-lock
    pub fn lock(&mut self);
    pub fn unlocked(&self) -> bool;
}
// server.rs
#[derive(Clone)] pub struct Handle;                             // sends to the service thread
pub fn spawn(service: Service) -> Handle;                       // ticks every second
impl Handle { pub fn serve(&self, r: impl BufRead, w: impl Write, role: Role); pub fn lock(&self); pub fn unlocked(&self) -> bool }
```

Who may do what:

| | Window | Command line |
|---|---|---|
| Before a password | `Status`, `Create`, `Unlock`, `Lock` | `Status`, `Create`, `Auth` |
| Everything else | while unlocked | on a connection where `Auth` succeeded |

`Auth` counts for that connection only, never makes `unlocked()` true, and works while the tray is locked. The vault is dropped when neither the user nor any authorised connection needs it. `Create` needs 10+ characters and counts as `Auth` or `Unlock` for its caller. `ChangePassword` also needs 10+. Auto-lock counts window requests only, except `Status`.

- [ ] **Step 1: Write failing tests** in `service/tests/service.rs`:
```rust
#[test] fn command_line_needs_the_password_even_when_unlocked()  // List → NotAllowed; after Auth → Ok
#[test] fn command_line_never_unlocks_the_tray()                 // Auth while locked: unlocked()==false, Window List → Locked; after disconnect Get by a new Cli → NotAllowed
#[test] fn wrong_password_is_reported()                          // Code::WrongPassword, still locked
#[test] fn lists_hold_no_secrets()                               // serialized List lacks password, notes and totp text
#[test] fn two_clients_edit_the_same_login()                     // A changes notes, B password, both with the same `before`; both survive
#[test] fn locks_when_idle()                                     // lock_minutes=1: 59 s unlocked, 61 s locked; Status doesn't count as activity
#[test] fn lock_ends_command_line_access_too()                   // Lock → an authorised Cli gets NotAllowed
#[test] fn bad_sequence_or_regex_is_refused()                    // Put with "{NOPE}" or title "re:(" → Invalid, nothing saved
#[test] fn rubbish_and_early_disconnects_are_survived() {
    let h = spawn(service_with("A"));
    let mut out = Vec::new();
    h.serve(&b"not json\n{\"id\":1,\"bo"[..], &mut out, Role::Cli);
    let huge = vec![b'x'; 2 * 1024 * 1024];
    h.serve(&huge[..], &mut Vec::new(), Role::Cli);
    assert!(matches!(ask(&h, Role::Window, Request::Status), Ok(Reply::Status { exists: true, .. })));
}
#[test] fn a_panic_locks_and_keeps_serving()                     // a cfg(test)-only hook panics inside handle; next Status answers, locked==true
```
- [ ] **Step 2:** `cargo test -p ferrokey-service` → fails to compile.
- [ ] **Step 3: Implement.** One thread owns `Service` and takes requests from a channel. Wrap `handle` in `catch_unwind`; after a panic, lock. `serve` ends the connection on a line over 1 MiB, never buffering past the limit; bad JSON gets `Invalid` with id 0. Always call `disconnect` when `serve` returns. `Import` reads the file here and never deletes it.
- [ ] **Step 4:** Same command → all pass.
- [ ] **Step 5: Commit** `Ferrokey rebuild: vault service`.

### Task 8: Windows calls

**Files:** Create `os/src/{lib,pipe,window,typing,tray}.rs`.

**Interfaces – Produces:**
```rust
// pipe.rs, ported from Ferrokey/src/bridge.rs (security descriptor, first-instance flag, remote clients refused)
pub fn listen(name: &str, on_conn: impl Fn(File, PathBuf) + Send + 'static) -> io::Result<()>;   // PathBuf = calling program
pub fn connect(name: &str, server_exe: &Path) -> io::Result<File>;                               // PermissionDenied if another program serves it
pub fn same_program(a: &Path, b: &Path) -> bool;
// window.rs
pub struct ActiveWindow { pub title: String, pub exe_path: String, pub handle: isize }
pub fn active_window() -> io::Result<ActiveWindow>;
pub fn wait_modifiers_released(timeout: Duration) -> bool;
// typing.rs
pub fn execute(actions: &[Action], step_delay: Duration) -> io::Result<()>;                      // 4 ms per character
// tray.rs
pub enum TrayEvent { Open, Lock, Quit }
pub fn single_instance(name: &str, on_open: impl Fn() + Send + 'static) -> bool;
pub fn run_tray(icon_rgba: Vec<u8>, size: u32, tooltip: impl Fn() -> String, on: impl Fn(TrayEvent) + Send + Sync + 'static) -> io::Result<()>; // blocks until Quit
```

- [ ] **Step 1: Write failing tests** in `os/tests/pipe.rs`, each with a random pipe name:
```rust
#[test] fn talks_both_ways_and_names_the_caller()   // echo a line; reported path is same_program as current_exe
#[test] fn refuses_an_impostor_server()             // connect(name, some other existing exe) → PermissionDenied
#[test] fn name_can_only_be_taken_once()            // second listen(name) → Err
```
Port `same_program_through_a_folder_link`.
- [ ] **Step 2:** `cargo test -p ferrokey-os` → fails to compile.
- [ ] **Step 3: Implement.** Don't port browser registration (stage 3) or the hotkey (stage 2).
- [ ] **Step 4:** Same command → all pass.
- [ ] **Step 5: Commit** `Ferrokey rebuild: Windows calls`.

### Task 9: The tray program

**Files:** Create `app/Cargo.toml` (binary `ferrokey-gui`), `app/build.rs`, `app/src/main.rs`; copy `Ferrokey/assets/{ferrokey.ico,tray.png}` to `assets/`.

**Interfaces – Consumes:** `Service::new`, `server::spawn`, `Handle::serve`, `pipe::listen`, `tray::{single_instance, run_tray}`, `identity::*`.
**Produces:** a running program answering on `identity::pipe_name()`.

- [ ] **Step 1: Implement `main`.** Single instance, load settings, spawn the service, listen on the pipe, run the tray. A caller that is `same_program` as `ferrokey.exe` beside this one becomes `Role::Cli`; any other caller is dropped. Tooltip: `ferrokey trial (locked)` / `(unlocked)`. The menu has Lock and Quit; Open arrives with the window. If the pipe can't be opened, show a message box saying why and exit.
- [ ] **Step 2:** `cargo build -p ferrokey-app`, then start it in the background with `FERROKEY_TEST_DIR` set to a new temp folder. `tasklist` shows it under 15 MB. Stop it by its own process id only.
- [ ] **Step 3: Commit** `Ferrokey rebuild: tray program`.

### Task 10: The command line

**Files:** Create `cli/src/{main,client,prompt}.rs`, `cli/tests/end_to_end.rs`, `README.md`.

**Interfaces – Consumes:** `proto::*`, `pipe::connect`, core's `sequence::plan`, `totp`, `password::generate`, os `typing` and `window`.
**Produces:**
```rust
pub struct Client; impl Client {
    pub fn connect() -> anyhow::Result<Self>;                   // starts `ferrokey-gui.exe --tray` beside it, waits up to 8 s
    pub fn ask(&mut self, r: Request) -> anyhow::Result<Reply>;
}
pub fn resolve<'a>(all: &'a [Summary], needle: &str) -> anyhow::Result<&'a Summary>;   // id prefix or exact title
```
Commands, arguments and output as in `Ferrokey/src/main.rs`: `init import list show add rm gen rule seq match probe type passwd`. Not `run`, `sync` or `--vault`. `gen` and `probe` need no service. `type` counts down, waits for modifier keys, then types from this program. Port `prompt.rs`; it strips only the line ending.

- [ ] **Step 1: Write the failing test** `end_to_end.rs`. It runs the two debug programs from one folder with `FERROKEY_TEST_DIR` set, passing passwords through standard input, and kills only the tray process it started:
```rust
#[test] fn a_vault_from_start_to_finish() {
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
}
#[test] fn resolve_by_id_or_title()     // prefix, title in any case, none, and several (lists them)
```
- [ ] **Step 2:** `cargo test -p ferrokey-cli` → fails.
- [ ] **Step 3: Implement.** The test builds `ferrokey-gui` first with `cargo build -p ferrokey-app`.
- [ ] **Step 4:** `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` → both clean.
- [ ] **Step 5: Check both directions against the old program.** In a temp folder, make a vault with the new `ferrokey.exe`, then run `Ferrokey/target/release/ferrokey.exe --vault <that file> list`. It lists the same logins. Add one with the old program, and the new one lists it.
- [ ] **Step 6: Write `README.md`:** what the trial is, how to build it, that it never touches the real vault, and this command for trying it on a copy:
```powershell
New-Item -ItemType Directory -Force "$env:APPDATA\ferrokey-trial" | Out-Null; Copy-Item "$env:APPDATA\ferrokey\vault.fkv" "$env:APPDATA\ferrokey-trial\vault.fkv"
```
Say that the user must run it in their own terminal: a folder the Claude app creates in `%APPDATA%` is visible only to that app.
- [ ] **Step 7: Commit** `Ferrokey rebuild: command line`.

## Done when

`cargo test --workspace` passes, the old and new programs read each other's vaults, `git diff --stat origin/main -- Ferrokey/src Ferrokey/extension Ferrokey/android` is empty, and the user has listed their logins from the copied vault with the new `ferrokey.exe`.
