//! The only place that holds the open vault. It decides who may ask what, and when to lock.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ferrokey_core::edit::{self, Fields, Put};
use ferrokey_core::entry::{Entry, MatchRule, VaultData};
use ferrokey_core::vault::{KdfParams, VaultError};
use ferrokey_core::window::{self, WindowInfo};
use ferrokey_core::{import, sequence};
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
    /// A command line that gave the password. Always false for a window.
    authorised: bool,
}

pub struct Service {
    dir: PathBuf,
    cfg: Config,
    kdf: KdfParams,
    clients: HashMap<ClientId, Client>,
    last_client: u64,
    /// Open while the user has it unlocked or a command line is authorised, and no longer.
    store: Option<Store>,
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
            active: None,
            #[cfg(test)]
            panic_in: None,
        }
    }

    pub fn connect(&mut self, role: Role) -> ClientId {
        self.last_client += 1;
        let id = ClientId(self.last_client);
        self.clients.insert(id, Client { role, authorised: false });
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
        self.lock_if_idle(now);
        let Some(client) = self.clients.get(&c) else {
            return Err(failure(Code::NotAllowed, "this connection isn't open any more"));
        };
        match (req, client.role) {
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
            (_, Role::Window) if self.active.is_none() => Err(failure(Code::Locked, "Ferrokey is locked")),
            (_, Role::Cli) if !client.authorised => {
                Err(failure(Code::NotAllowed, "the master password is needed first"))
            }
            (req, role) => {
                if role == Role::Window {
                    self.active = Some(now);
                }
                self.use_vault(req)
            }
        }
    }

    /// Call every second or so.
    pub fn tick(&mut self, now: Instant) {
        #[cfg(test)]
        self.panic_if_asked("tick");
        self.lock_if_idle(now);
    }

    /// For everyone: command lines have to give the password again too.
    pub fn lock(&mut self) {
        self.active = None;
        self.clients.values_mut().for_each(|c| c.authorised = false);
        self.store = None;
    }

    /// Has the user unlocked it? A command line with access doesn't count.
    pub fn unlocked(&self) -> bool {
        self.active.is_some()
    }

    fn lock_if_idle(&mut self, now: Instant) {
        // 0 counts as one minute, as it always has.
        let idle = Duration::from_secs(self.cfg.lock_minutes.max(1).saturating_mul(60));
        if self.active.is_some_and(|t| now.saturating_duration_since(t) > idle) {
            self.lock();
        }
    }

    fn close_if_unneeded(&mut self) {
        if self.active.is_none() && !self.clients.values().any(|c| c.authorised) {
            self.store = None;
        }
    }

    // ------------------------------------------------------------ before the password

    fn vault_path(&self) -> Result<PathBuf, Failure> {
        self.cfg.vault_path(&self.dir).map_err(|e| failure(Code::Failed, e))
    }

    fn status(&self) -> Response {
        let vault = self.vault_path()?;
        // Not knowing isn't the same as there being none.
        let exists = vault.try_exists().map_err(|e| failure(Code::Failed, format!("{}: {e}", vault.display())))?;
        Ok(Reply::Status { exists, locked: !self.unlocked(), vault })
    }

    fn create(&mut self, c: ClientId, password: &str, now: Instant) -> Response {
        let path = self.vault_path()?;
        if matches!(path.try_exists(), Ok(true)) {
            return Err(failure(Code::Invalid, StoreError::Exists(path)));
        }
        // What's in memory may be the last copy.
        if self.store.is_some() {
            let m = format!("the vault is open, but its file {} is gone; put that back first", path.display());
            return Err(failure(Code::Invalid, m));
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
            self.refresh()?.verify_password(password).map_err(|e| failure(Code::Failed, e))?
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
            if let Some(client) = self.clients.get_mut(&c) {
                client.authorised = false;
            }
            self.close_if_unneeded();
            return Err(failure(Code::WrongPassword, VaultError::WrongPassword));
        }
        self.admit(c, now);
        Ok(Reply::Ok)
    }

    fn admit(&mut self, c: ClientId, now: Instant) {
        match self.clients.get_mut(&c) {
            Some(Client { role: Role::Window, .. }) => self.active = Some(now),
            Some(client) => client.authorised = true,
            None => {}
        }
    }

    // ------------------------------------------------------------ after it

    /// The caller may.
    fn use_vault(&mut self, req: Request) -> Response {
        match req {
            Request::List { query } => Ok(Reply::List(list(self.refresh()?.data(), &query))),
            Request::Get { id } => {
                let e = self.refresh()?.data().get(id).ok_or_else(no_such_login)?;
                Ok(Reply::Login { fields: Fields::from(e), created: e.created, modified: e.modified })
            }
            Request::MatchWindow { exe_path, title } => {
                let all = window::candidates(&self.refresh()?.data().entries, &WindowInfo { title, exe_path });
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
            Request::Import { file, include_trash } => self.import(&file, include_trash),
            Request::ChangePassword { new } => {
                check_new_password(&new)?;
                let result = self.store()?.change_password(&new);
                self.password_changed(result)
            }
            Request::Status
            | Request::Create { .. }
            | Request::Auth { .. }
            | Request::Unlock { .. }
            | Request::Lock => Err(failure(Code::Failed, "this request doesn't need the vault")),
        }
    }

    fn import(&mut self, file: &Path, include_trash: bool) -> Response {
        let raw = read_export(file)?;
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let report = import::protonpass::parse(&name, &raw, include_trash, unix_now())
            .map_err(|e| failure(Code::Invalid, format!("{}: {e}", file.display())))?;
        let found = report.entries.len();
        let stats = self.change(|d| import::merge(d, report.entries, unix_now()))?;
        Ok(Reply::Imported {
            found,
            added: stats.added,
            updated: stats.updated,
            unchanged: stats.unchanged,
            kept: stats.kept,
            skipped_trashed: report.skipped_trashed,
            skipped_other: report.skipped_other,
        })
    }

    fn password_changed(&mut self, result: Result<(), StoreError>) -> Response {
        match result {
            Ok(()) => Ok(Reply::Ok),
            // The new password counts all the same, so this mustn't look like a failure.
            Err(e @ StoreError::OldBackupLeft(..)) => Ok(Reply::Warning(e.to_string())),
            Err(e) => Err(self.store_failure(e)),
        }
    }

    // ------------------------------------------------------------ the file

    fn store(&mut self) -> Result<&mut Store, Failure> {
        self.store.as_mut().ok_or_else(|| failure(Code::Locked, "Ferrokey is locked"))
    }

    /// The vault as it is on disk now, or as we know it if another program holds the file for a moment.
    fn refresh(&mut self) -> Result<&Store, Failure> {
        match self.store()?.refresh() {
            Ok(_) | Err(StoreError::Io(_)) => self.store().map(|s| &*s),
            Err(e) => Err(self.store_failure(e)),
        }
    }

    fn change<R>(&mut self, f: impl FnOnce(&mut VaultData) -> R) -> Result<R, Failure> {
        let result = self.store()?.change(f);
        result.map_err(|e| self.store_failure(e))
    }

    /// What went wrong with the vault that's open. Locks if its file is no longer that vault.
    fn store_failure(&mut self, e: StoreError) -> Failure {
        match e {
            StoreError::ChangedOutside => failure(Code::ChangedOutside, e),
            // Not locked: what's in memory may be the last copy.
            StoreError::Missing(path) => {
                let m = format!(
                    "the vault file {} is gone, so nothing was read or saved; put it back (a backup may be beside it, \
                     ending in .bak) before locking or closing Ferrokey",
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
    let fits = |e: &&Entry| has(&e.title) || has(e.login_name()) || has(&e.group) || e.urls.iter().any(|u| has(u));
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
        url: e.urls.first().cloned().unwrap_or_default(),
        rules: e.rules.iter().map(known).collect(),
        has_totp: !e.totp.is_empty(),
    }
}

fn read_export(path: &Path) -> Result<Zeroizing<Vec<u8>>, Failure> {
    // The tray's current folder isn't the caller's.
    if !path.is_absolute() {
        return Err(failure(Code::Invalid, "give the full path of the file to import"));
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
        assert!(s.store.is_none() && s.clients.values().all(|c| !c.authorised));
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
