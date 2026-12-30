//! The only place that holds the open vault. It decides who may ask what, and when to lock.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ferrokey_core::edit::{self, Fields, Put};
use ferrokey_core::entry::{Entry, MatchRule, VaultData};
use ferrokey_core::import::{self, ImportReport};
use ferrokey_core::sequence;
use ferrokey_core::site::page_host;
use ferrokey_core::vault::{KdfParams, VaultError};
use ferrokey_core::window::{self, WindowInfo};
use zeroize::Zeroizing;

use crate::config::Config;
use crate::proto::{Code, Failure, Reply, Request, Response, Summary};
use crate::store::{Store, StoreError};

const MIN_PASSWORD: usize = 10;
const MAX_IMPORT_MIB: u64 = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The user at the tray. What it unlocks stays unlocked when it closes.
    Window,
    /// Needs the master password on every connection, and never unlocks the tray.
    Cli,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClientId(u64);

struct Client {
    role: Role,
    /// When a command line with access last used it. None = it has none. Always None for a window.
    authorised: Option<Instant>,
}

pub struct Service {
    dir: PathBuf,
    cfg: Config,
    kdf: KdfParams,
    clients: HashMap<ClientId, Client>,
    last_client: u64,
    /// Open while the user has it unlocked or a command line is authorised, and no longer.
    store: Option<Store>,
    /// The open vault's file was gone when last looked at.
    was_missing: bool,
    /// When the user last did something. None = they haven't unlocked.
    active: Option<Instant>,
    /// Panic at the next call of this name.
    #[cfg(test)]
    pub(crate) panic_in: Option<&'static str>,
}

impl Service {
    /// `dir` holds the settings, and the vault unless they say it's elsewhere.
    pub fn new(dir: PathBuf, cfg: Config) -> Self {
        Self::with_kdf(dir, cfg, KdfParams::default())
    }

    /// For tests: a new vault gets these settings instead of the slow, safe ones.
    #[doc(hidden)]
    pub fn with_kdf(dir: PathBuf, cfg: Config, kdf: KdfParams) -> Self {
        Self {
            dir,
            cfg,
            kdf,
            clients: HashMap::new(),
            last_client: 0,
            store: None,
            was_missing: false,
            active: None,
            #[cfg(test)]
            panic_in: None,
        }
    }

    pub fn connect(&mut self, role: Role) -> ClientId {
        self.last_client += 1;
        let id = ClientId(self.last_client);
        self.clients.insert(id, Client { role, authorised: None });
        id
    }

    pub fn disconnect(&mut self, c: ClientId) {
        #[cfg(test)]
        self.panic_if_asked("disconnect");
        self.clients.remove(&c);
        self.close_if_unneeded();
    }

    pub fn handle(&mut self, c: ClientId, req: Request, now: Instant) -> Response {
        #[cfg(test)]
        self.panic_if_asked("handle");
        // The PC may have slept since the last tick.
        self.end_idle(now);
        match (req, self.client(c)?.role) {
            (Request::Status, _) => self.status(),
            (Request::Create { password }, _) => self.create(c, &password, now),
            (Request::Unlock { password }, Role::Window) | (Request::Auth { password }, Role::Cli) => {
                self.sign_in(c, &password, now)
            }
            (Request::Lock, Role::Window) => {
                self.lock();
                Ok(Reply::Ok)
            }
            (Request::Unlock { .. } | Request::Lock, Role::Cli) => {
                Err(failure(Code::NotAllowed, "only Ferrokey's own window can lock or unlock it"))
            }
            (Request::Auth { .. }, Role::Window) => {
                Err(failure(Code::NotAllowed, "the window has to unlock Ferrokey instead"))
            }
            (Request::Import { file, include_trash }, _) => {
                self.permit(c, now)?;
                self.merge(c, read_export(&file, include_trash)?, now)
            }
            (req, _) => {
                self.permit(c, now)?;
                self.use_vault(req)
            }
        }
    }

    /// May this caller use the vault now? Counts as using it.
    pub(crate) fn permit(&mut self, c: ClientId, now: Instant) -> Result<(), Failure> {
        self.end_idle(now);
        let client = self.client(c)?;
        let (last_used, refusal) = match client.role {
            Role::Window => (&mut self.active, failure(Code::Locked, "Ferrokey is locked")),
            Role::Cli => (&mut client.authorised, failure(Code::NotAllowed, "the master password is needed first")),
        };
        *last_used.as_mut().ok_or(refusal)? = now;
        Ok(())
    }

    /// The second half of `Import`. Asks again whether the caller may: reading the file can take long enough for
    /// Ferrokey to be locked meanwhile.
    pub(crate) fn merge(&mut self, c: ClientId, export: ImportReport, now: Instant) -> Response {
        self.permit(c, now)?;
        let found = export.entries.len();
        let stats = self.change(|d| import::merge(d, export.entries, unix_now()))?;
        Ok(Reply::Imported {
            found,
            added: stats.added,
            updated: stats.updated,
            unchanged: stats.unchanged,
            kept: stats.kept,
            skipped_trashed: export.skipped_trashed,
            skipped_other: export.skipped_other,
        })
    }

    /// Call every second or so.
    pub fn tick(&mut self, now: Instant) {
        #[cfg(test)]
        self.panic_if_asked("tick");
        self.end_idle(now);
    }

    /// For everyone: command lines have to give the password again too.
    pub fn lock(&mut self) {
        self.active = None;
        self.clients.values_mut().for_each(|c| c.authorised = None);
        self.close_if_unneeded();
    }

    /// Has the user unlocked it? A command line with access doesn't count.
    pub fn unlocked(&self) -> bool {
        self.active.is_some()
    }

    fn client(&mut self, c: ClientId) -> Result<&mut Client, Failure> {
        self.clients.get_mut(&c).ok_or_else(|| failure(Code::NotAllowed, "this connection isn't open any more"))
    }

    /// Lock when the user has been away, and end the access of each command line that has been quiet as long.
    fn end_idle(&mut self, now: Instant) {
        // 0 counts as one minute, as it always has.
        let idle = Duration::from_secs(self.cfg.lock_minutes.max(1).saturating_mul(60));
        let over = |t: Instant| now.saturating_duration_since(t) > idle;
        if self.active.is_some_and(over) {
            self.lock();
        }
        for client in self.clients.values_mut() {
            client.authorised.take_if(|t| over(*t));
        }
        self.close_if_unneeded();
    }

    fn close_if_unneeded(&mut self) {
        if self.active.is_none() && self.clients.values().all(|c| c.authorised.is_none()) {
            self.store = None;
            self.was_missing = false;
        }
    }

    // ------------------------------------------------------------ before the password

    /// Of the open vault, whatever the settings say about it by now. Their advice may be to restart, which would
    /// throw away what's in memory.
    fn vault_path(&self) -> Result<PathBuf, Failure> {
        match &self.store {
            Some(store) => Ok(store.path().into()),
            None => self.cfg.vault_path(&self.dir).map_err(|e| failure(Code::Failed, e)),
        }
    }

    fn status(&mut self) -> Response {
        let vault = self.vault_path()?;
        // Not knowing isn't the same as there being none.
        let exists = vault.try_exists().map_err(|e| failure(Code::Failed, format!("{}: {e}", vault.display())))?;
        self.was_missing |= self.store.is_some() && !exists;
        Ok(Reply::Status { exists, locked: !self.unlocked(), vault })
    }

    fn create(&mut self, c: ClientId, password: &str, now: Instant) -> Response {
        let path = self.vault_path()?;
        if matches!(path.try_exists(), Ok(true)) {
            return Err(failure(Code::Invalid, StoreError::Exists(path)));
        }
        // What's in memory may be the last copy.
        if self.store.is_some() {
            let gone = self.store_failure(StoreError::Missing(path));
            return Err(Failure { code: Code::Invalid, ..gone });
        }
        check_new_password(password)?;
        match Store::create(&path, password, self.kdf) {
            Ok(store) => self.store = Some(store),
            Err(e @ StoreError::Exists(_)) => return Err(failure(Code::Invalid, e)),
            Err(e) => return Err(failure(Code::Failed, e)),
        }
        self.admit(c, now);
        Ok(Reply::Ok)
    }

    /// `Unlock` and `Auth`. The password is checked even if the vault is open already.
    fn sign_in(&mut self, c: ClientId, password: &str, now: Instant) -> Response {
        let path = self.vault_path()?;
        let right = if self.store.is_some() {
            if !self.refresh()? {
                return Err(self.store_failure(StoreError::Missing(path)));
            }
            self.store()?.verify_password(password).map_err(|e| failure(Code::Failed, e))?
        } else {
            match Store::open(&path, password) {
                Ok(store) => {
                    self.store = Some(store);
                    true
                }
                Err(StoreError::Vault(VaultError::WrongPassword)) => false,
                Err(e @ StoreError::Missing(_)) => return Err(failure(Code::NoVault, e)),
                Err(e) => return Err(failure(Code::Failed, e)),
            }
        };
        if !right {
            self.client(c)?.authorised = None;
            self.close_if_unneeded();
            return Err(failure(Code::WrongPassword, VaultError::WrongPassword));
        }
        self.admit(c, now);
        Ok(Reply::Ok)
    }

    fn admit(&mut self, c: ClientId, now: Instant) {
        match self.clients.get_mut(&c) {
            Some(Client { role: Role::Window, .. }) => self.active = Some(now),
            Some(client) => client.authorised = Some(now),
            None => {}
        }
    }

    // ------------------------------------------------------------ after it

    /// The caller may.
    fn use_vault(&mut self, req: Request) -> Response {
        match req {
            Request::List { query } => Ok(Reply::List(list(self.read()?, &query))),
            Request::Get { id } => {
                let e = self.read()?.get(id).ok_or_else(no_such_login)?;
                Ok(Reply::Login { fields: Fields::from(e), created: e.created, modified: e.modified })
            }
            Request::MatchWindow { exe_path, title } => {
                let all = window::candidates(&self.read()?.entries, &WindowInfo { title, exe_path });
                let list = all.iter().map(|c| (c.id, c.score, c.explicit)).collect();
                Ok(Reply::Matches { list, winner: window::clear_winner(&all) })
            }
            Request::Put { id, before, after } => {
                check_put(before.as_ref(), &after)?;
                let put = self.change(|d| edit::put(d, id, before.as_ref(), &after, unix_now()))?;
                let change = match put {
                    Put::Added => "added",
                    Put::Updated => "updated",
                    Put::Unchanged => "unchanged",
                };
                Ok(Reply::Saved { id, change: change.into() })
            }
            Request::Delete { id } => {
                if self.change(|d| d.remove(id, unix_now()))? {
                    Ok(Reply::Ok)
                } else {
                    Err(no_such_login())
                }
            }
            Request::ChangePassword { new } => {
                check_new_password(&new)?;
                let result = self.store()?.change_password(&new);
                self.password_changed(result)
            }
            Request::Status
            | Request::Create { .. }
            | Request::Auth { .. }
            | Request::Unlock { .. }
            | Request::Lock
            | Request::Import { .. } => Err(failure(Code::Failed, "this request is answered elsewhere")),
        }
    }

    fn password_changed(&mut self, result: Result<(), StoreError>) -> Response {
        let reply = match result {
            // The new password counts all the same, so this mustn't look like a failure.
            Err(e @ StoreError::OldBackupLeft(..)) => Ok(Reply::Warning(e.to_string())),
            result => result.map(|()| Reply::Ok),
        };
        self.settle(reply)
    }

    // ------------------------------------------------------------ the file

    fn store(&mut self) -> Result<&mut Store, Failure> {
        self.store.as_mut().ok_or_else(|| failure(Code::Locked, "Ferrokey is locked"))
    }

    /// Take over what another program changed. False = the file is gone, and what's in memory is all there is.
    fn refresh(&mut self) -> Result<bool, Failure> {
        match self.store()?.refresh() {
            // Another program holds it for a moment.
            Err(StoreError::Io(_)) => Ok(true),
            Err(StoreError::Missing(_)) => {
                self.was_missing = true;
                Ok(false)
            }
            Ok(true) if self.was_missing => Err(self.store_failure(StoreError::ChangedOutside)),
            result => self.settle(result).map(|_| true),
        }
    }

    /// The vault as it is on disk now, or as we know it if the file can't be read or is gone: then this is the
    /// user's chance to look up what a backup may lack.
    fn read(&mut self) -> Result<&VaultData, Failure> {
        self.refresh()?;
        self.store().map(|s| s.data())
    }

    fn change<R>(&mut self, f: impl FnOnce(&mut VaultData) -> R) -> Result<R, Failure> {
        let result = self.store()?.change(f);
        self.settle(result)
    }

    /// Success means the file is there and is the one we know.
    fn settle<R>(&mut self, result: Result<R, StoreError>) -> Result<R, Failure> {
        match result {
            Ok(done) => {
                self.was_missing = false;
                Ok(done)
            }
            Err(e) => Err(self.store_failure(e)),
        }
    }

    /// What went wrong with the vault that's open. Locks if its file is no longer that vault.
    fn store_failure(&mut self, e: StoreError) -> Failure {
        match e {
            // An older copy, most likely, and what was newer here has just made way for it. Said once.
            StoreError::ChangedOutside if std::mem::take(&mut self.was_missing) => {
                let m = "the vault file is back, but it isn't the version that was open here, so recent changes may be \
                         missing. It has been loaded, and nothing was saved; please check your recent changes, then \
                         try again";
                failure(Code::ChangedOutside, m)
            }
            StoreError::ChangedOutside => failure(Code::ChangedOutside, e),
            // Not locked: what's in memory may be the last copy.
            StoreError::Missing(path) => {
                self.was_missing = true;
                let m = format!(
                    "the vault file {} is gone, so nothing can be saved. Put the original back if you can, for \
                     example from the Recycle Bin. There may be a backup beside it, ending in .bak, but it may lack the \
                     most recent change: look up and write down what you changed lately before you restore it, or \
                     lock or close Ferrokey",
                    path.display()
                );
                failure(Code::Failed, m)
            }
            // This PC's trouble, not the file's.
            StoreError::Vault(VaultError::Crypto) => failure(Code::Failed, e),
            StoreError::Vault(e) => {
                self.lock();
                let why = match e {
                    // Nobody typed one.
                    VaultError::WrongPassword => "it has another password, or it's damaged".into(),
                    e => e.to_string(),
                };
                let m = format!(
                    "the vault file was replaced by one that can't be opened with the password used here ({why}); \
                     nothing was saved, and Ferrokey is locked now. Try again with that vault's master password"
                );
                failure(Code::ChangedOutside, m)
            }
            e => failure(Code::Failed, e),
        }
    }

    #[cfg(test)]
    pub(crate) fn connections(&self) -> usize {
        self.clients.len()
    }

    #[cfg(test)]
    fn panic_if_asked(&mut self, call: &'static str) {
        if self.panic_in.take_if(|asked| *asked == call).is_some() {
            panic!("on purpose, in {call}");
        }
    }
}

fn failure(code: Code, message: impl ToString) -> Failure {
    Failure { code, message: message.to_string() }
}

fn no_such_login() -> Failure {
    failure(Code::NotFound, "there is no such login (any more)")
}

fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn check_new_password(password: &str) -> Result<(), Failure> {
    if password.chars().count() < MIN_PASSWORD {
        let m = format!("use at least {MIN_PASSWORD} characters (a few random words works well)");
        return Err(failure(Code::Invalid, m));
    }
    Ok(())
}

/// Only what's new is checked, so a login that already has a broken rule can still be edited.
fn check_put(before: Option<&Fields>, after: &Fields) -> Result<(), Failure> {
    // `put` trims it too.
    fn seq(f: &Fields) -> &str {
        f.sequence.as_deref().unwrap_or_default().trim()
    }
    if before.is_none_or(|b| seq(b) != seq(after)) {
        sequence::parse(seq(after)).map_err(|e| failure(Code::Invalid, e))?;
    }
    for rule in &after.rules {
        if before.is_none_or(|b| !b.rules.contains(rule)) {
            window::check_rule(rule).map_err(|e| failure(Code::Invalid, e))?;
        }
    }
    Ok(())
}

/// Logins with `query` in the title, login name, group or a link, by title.
fn list(d: &VaultData, query: &str) -> Vec<Summary> {
    let q = query.to_lowercase();
    let has = |s: &str| s.to_lowercase().contains(&q);
    let has_url = |e: &Entry| e.urls.iter().any(|u| has(&without_password(u)));
    let fits = |e: &&Entry| has(&e.title) || has(e.login_name()) || has(&e.group) || has_url(e);
    let mut found: Vec<&Entry> = d.entries.iter().filter(fits).collect();
    found.sort_by_key(|e| e.title.to_lowercase());
    found.into_iter().map(summary).collect()
}

fn summary(e: &Entry) -> Summary {
    // Unknown fields may be secrets.
    let known = |r: &MatchRule| MatchRule { exe: r.exe.clone(), title: r.title.clone(), ..Default::default() };
    Summary {
        id: e.id,
        title: e.title.clone(),
        login_name: e.login_name().into(),
        group: e.group.clone(),
        url: e.urls.first().map(|u| without_password(u)).unwrap_or_default(),
        rules: e.rules.iter().map(known).collect(),
        has_totp: !e.totp.is_empty(),
    }
}

/// A link with an `@` may hold a name and password, so of that only the host is shown, or nothing.
fn without_password(url: &str) -> String {
    let Some((before, after)) = url.rsplit_once('@') else { return url.into() };
    // With one of these before the last `@`, what looks like the host may be part of the name or password.
    let host_follows = before.split_once("://").is_some_and(|(_, user)| !user.contains(['/', '?', '#']));
    let host = if host_follows {
        page_host(url)
    } else if after.contains('.') {
        // Most likely the real host, so what comes before it is a name or password.
        None
    } else {
        plain_host(url)
    };
    host.unwrap_or_default()
}

/// The host of a link whose `@` comes later, as in `https://medium.com/@name`. None unless a plain host name is all
/// there is before the first `/`, `?` or `#`. With a port, `bob.smith:12/3@a.example` would show a user name.
fn plain_host(url: &str) -> Option<String> {
    let only = |s: &str, signs: &[char]| s.chars().all(|c| c.is_ascii_alphanumeric() || signs.contains(&c));
    let (scheme, rest) = url.split_once("://")?;
    let host = &rest[..rest.find(['/', '?', '#'])?];
    let plain = !scheme.is_empty() && only(scheme, &['+', '.', '-']) && only(host, &['.', '-']) && host.contains('.');
    if plain { page_host(&format!("https://{host}")) } else { None }
}

/// Read and understand an export: the first half of `Import`. It may take as long as the drive likes, so the
/// service's thread must not wait for it.
pub(crate) fn read_export(file: &Path, include_trash: bool) -> Result<ImportReport, Failure> {
    let raw = read_file(file)?;
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    import::protonpass::parse(&name, &raw, include_trash, unix_now())
        .map_err(|e| failure(Code::Invalid, format!("{}: {e}", file.display())))
}

/// Is it on a drive or a network share? Reading a pipe or a device may never end.
fn is_plain_file(path: &Path) -> bool {
    // Windows' own reading of it, which knows that some names mean a device wherever they are.
    let Ok(path) = std::path::absolute(path) else { return false };
    let Some(Component::Prefix(prefix)) = path.components().next() else { return false };
    match prefix.kind() {
        Prefix::Disk(_) | Prefix::VerbatimDisk(_) => true,
        // Another PC's pipes, or this one's by its network name.
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
            let pipes = ["pipe", "ipc$", "mailslot"].iter().any(|s| share.eq_ignore_ascii_case(s));
            !pipes && server != "." && server != "?"
        }
        Prefix::Verbatim(_) | Prefix::DeviceNS(_) => false,
    }
}

fn read_file(path: &Path) -> Result<Zeroizing<Vec<u8>>, Failure> {
    // The tray's current folder isn't the caller's.
    if !path.is_absolute() {
        return Err(failure(Code::Invalid, "give the full path of the file to import"));
    }
    if !is_plain_file(path) {
        return Err(failure(Code::Invalid, "only a file on a drive or a network share can be imported"));
    }
    let failed = |e: std::io::Error| failure(Code::Failed, format!("{}: {e}", path.display()));
    let mut file = File::open(path).map_err(failed)?;
    let len = file.metadata().map_err(failed)?.len();
    if len > MAX_IMPORT_MIB * 1024 * 1024 {
        let m = format!("{} is larger than {MAX_IMPORT_MIB} MiB, so it can't be an export", path.display());
        return Err(failure(Code::Invalid, m));
    }
    // Sized up front and never past that: a buffer that grew would leave unwiped copies behind.
    // Too little memory must be an error, not the end of the tray.
    let mut raw = Zeroizing::new(Vec::new());
    raw.try_reserve_exact(len as usize).map_err(|e| failed(e.into()))?;
    (&mut file).take(len).read_to_end(&mut raw).map_err(failed)?;
    if file.read(&mut [0]).map_err(failed)? > 0 {
        return Err(failure(Code::Failed, format!("{} is still being written; try again", path.display())));
    }
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use tempfile::{TempDir, tempdir};

    use super::*;

    const PW: &str = "a long password";
    const FAST: KdfParams = KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 };

    fn service() -> (TempDir, Service) {
        let dir = tempdir().unwrap();
        Store::create(&dir.path().join("vault.fkv"), PW, FAST).unwrap();
        let s = Service::with_kdf(dir.path().into(), Config::default(), FAST);
        (dir, s)
    }

    fn sign_in(s: &mut Service, role: Role, password: &str) -> (ClientId, Response) {
        let (c, password) = (s.connect(role), Zeroizing::new(password.to_string()));
        let req = if role == Role::Window { Request::Unlock { password } } else { Request::Auth { password } };
        (c, s.handle(c, req, Instant::now()))
    }

    #[test]
    fn the_vault_is_dropped_when_nobody_needs_it() {
        let (_dir, mut s) = service();
        let (a, _) = sign_in(&mut s, Role::Cli, PW);
        let (b, _) = sign_in(&mut s, Role::Cli, PW);
        s.disconnect(a);
        assert!(s.store.is_some());
        s.disconnect(b);
        assert!(s.store.is_none());
        assert!(sign_in(&mut s, Role::Cli, "wrong").1.is_err() && s.store.is_none());

        // The last one with access gives a wrong password.
        let (c, _) = sign_in(&mut s, Role::Cli, PW);
        let wrong = Request::Auth { password: Zeroizing::new("wrong".into()) };
        assert!(s.handle(c, wrong, Instant::now()).is_err() && s.store.is_none());

        // The user's own access outlives every connection, and ends with a lock.
        let (w, _) = sign_in(&mut s, Role::Window, PW);
        s.disconnect(w);
        s.disconnect(c);
        assert!(s.store.is_some() && s.unlocked());
        sign_in(&mut s, Role::Cli, PW).1.unwrap();
        s.lock();
        assert!(s.store.is_none() && s.clients.values().all(|c| c.authorised.is_none()));

        // The last one with access stays quiet for too long.
        let now = Instant::now();
        sign_in(&mut s, Role::Cli, PW).1.unwrap();
        s.tick(now + Duration::from_secs(14 * 60));
        assert!(s.store.is_some());
        s.tick(now + Duration::from_secs(16 * 60));
        assert!(s.store.is_none());
    }

    #[test]
    fn a_new_password_with_the_old_backup_left_is_a_warning() {
        let (_dir, mut s) = service();
        sign_in(&mut s, Role::Window, PW).1.unwrap();
        let e = StoreError::OldBackupLeft(r"C:\x\vault.bak".into(), std::io::Error::other("in use"));
        let Ok(Reply::Warning(m)) = s.password_changed(Err(e)) else { panic!() };
        assert!(m.contains("was changed") && m.contains("vault.bak"), "{m}");
        assert!(s.unlocked());
    }

    #[test]
    fn trouble_on_this_pc_is_not_taken_for_a_replaced_file() {
        let (_dir, mut s) = service();
        sign_in(&mut s, Role::Window, PW).1.unwrap();
        assert_eq!(s.store_failure(VaultError::Crypto.into()).code, Code::Failed);
        assert!(s.unlocked());
    }
}
