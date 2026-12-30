//! The vault file on disk. Whatever goes wrong while saving, the old vault stays readable
//! and what's in memory stays what's on disk.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use ferrokey_core::entry::VaultData;
use ferrokey_core::vault::{KdfParams, OpenVault, VaultError};
use sha2::{Digest, Sha256};

/// No message may quote what's in the vault.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("there is no vault at {0}")]
    Missing(PathBuf),
    #[error("a vault already exists at {0}")]
    Exists(PathBuf),
    #[error("another program changed the vault; its version was loaded and nothing was saved, so please try again")]
    ChangedOutside,
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error("the vault can't be read or saved: {0}")]
    Io(#[from] io::Error),
    /// The one error after which the change stands.
    #[error(
        "the master password was changed, but the old backup {0} still opens with the old one and can't be deleted: {1}"
    )]
    OldBackupLeft(PathBuf, io::Error),
}

/// An open vault and its file.
#[derive(Debug)]
pub struct Store {
    path: PathBuf,
    vault: OpenVault,
    /// Of the file as last read or written: a different one means another program changed it.
    hash: [u8; 32],
}

impl Store {
    pub fn create(path: &Path, password: &str, kdf: KdfParams) -> Result<Self, StoreError> {
        check_name(path)?;
        refuse_existing(path)?;
        // With only a backup left, it's the last copy of someone's logins, and the first change would replace it.
        refuse_existing(&path.with_extension("bak"))?;
        let vault = OpenVault::create(password, kdf)?;
        let sealed = vault.seal()?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(naming(dir))?;
        }
        let new = Temp::write(path.with_extension("tmp"), &sealed)?;
        // Making the key took a while.
        refuse_existing(path)?;
        new.replace(path)?;
        Ok(Self { path: path.into(), vault, hash: hash(&sealed) })
    }

    pub fn open(path: &Path, password: &str) -> Result<Self, StoreError> {
        check_name(path)?;
        let raw = read(path)?;
        Ok(Self { path: path.into(), vault: OpenVault::open(&raw, password)?, hash: hash(&raw) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn data(&self) -> &VaultData {
        &self.vault.data
    }

    /// Change the data and save it. If that fails, or `f` panics, nothing has changed.
    /// If another program changed the file, its version is loaded, nothing is saved and `f` may not have run.
    /// Whatever `f` alters is saved, even if it then returns an error of its own: decide before altering.
    pub fn change<R>(&mut self, f: impl FnOnce(&mut VaultData) -> R) -> Result<R, StoreError> {
        let mut next = self.copy()?;
        let result = f(&mut next.data);
        if next.data != self.vault.data {
            self.save(next)?;
        }
        Ok(result)
    }

    /// Load the file again if another program changed it. True = it did.
    /// If it's gone or doesn't open with our key, that's an error and the data here stays as it was.
    pub fn refresh(&mut self) -> Result<bool, StoreError> {
        match self.current() {
            Ok(_) => Ok(false),
            Err(StoreError::ChangedOutside) => Ok(true),
            Err(e) => Err(e),
        }
    }

    /// Also deletes the backup, which still opens with the old password.
    /// After `OldBackupLeft` the new password counts all the same.
    pub fn change_password(&mut self, new: &str) -> Result<(), StoreError> {
        self.change_password_with(new, |backup| fs::remove_file(backup))
    }

    fn change_password_with(
        &mut self,
        new: &str,
        delete: impl FnOnce(&Path) -> io::Result<()>,
    ) -> Result<(), StoreError> {
        let mut next = self.copy()?;
        next.change_password(new)?;
        self.save(next)?;
        let backup = self.path.with_extension("bak");
        match delete(&backup) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(StoreError::OldBackupLeft(backup, e)),
            _ => Ok(()),
        }
    }

    pub fn verify_password(&self, pw: &str) -> Result<bool, StoreError> {
        Ok(self.vault.verify_password(pw)?)
    }

    /// The file's bytes, if they're still the ones we know. If not, load them and say `ChangedOutside`.
    fn current(&mut self) -> Result<Vec<u8>, StoreError> {
        let raw = read(&self.path)?;
        let hash = hash(&raw);
        if hash == self.hash {
            return Ok(raw);
        }
        self.vault = self.vault.reopen(&raw)?;
        self.hash = hash;
        Err(StoreError::ChangedOutside)
    }

    /// A second copy of the open vault to work on, so there's nothing to undo when something fails.
    fn copy(&mut self) -> Result<OpenVault, StoreError> {
        let raw = self.current()?;
        Ok(self.vault.reopen(&raw)?)
    }

    /// Put `next` on disk, and only then in memory.
    fn save(&mut self, next: OpenVault) -> Result<(), StoreError> {
        let sealed = next.seal()?;
        let new = self.prepare(&sealed)?;
        self.swap(new)?;
        self.vault = next;
        self.hash = hash(&sealed);
        Ok(())
    }

    /// Everything before the vault itself is touched: the new file is written out in full and the old one backed up.
    fn prepare(&mut self, sealed: &[u8]) -> Result<Temp, StoreError> {
        let new = Temp::write(self.path.with_extension("tmp"), sealed)?;
        let old = self.current()?;
        // Not copied straight over the previous backup: if that failed halfway, there'd be no good backup left.
        Temp::write(self.path.with_extension("bak.tmp"), &old)?.replace(&self.path.with_extension("bak"))?;
        Ok(new)
    }

    /// Looks at the file once more, because writing the backup took a moment.
    fn swap(&mut self, new: Temp) -> Result<(), StoreError> {
        self.current()?;
        Ok(new.replace(&self.path)?)
    }
}

/// A file written out in full, to take another's place in one step. Deleted if it doesn't get that far.
pub(crate) struct Temp {
    path: PathBuf,
    /// Kept open so no other program can write to it before it's in place.
    file: File,
    in_place: bool,
}

impl Temp {
    /// Replaces what a crash may have left at `path`.
    pub(crate) fn write(path: PathBuf, bytes: &[u8]) -> io::Result<Self> {
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_DELETE: u32 = 4; // also covers renaming
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(&path)
            .map_err(naming(&path))?;
        // From here on a failure deletes it.
        let mut new = Self { path, file, in_place: false };
        new.file.write_all(bytes).and_then(|()| new.file.sync_all()).map_err(naming(&new.path))?;
        Ok(new)
    }

    pub(crate) fn replace(mut self, target: &Path) -> io::Result<()> {
        fs::rename(&self.path, target).map_err(naming(target))?;
        self.in_place = true;
        // Also flushes the renaming, so a power cut now is less likely to undo it. It has happened either way.
        let _ = self.file.sync_all();
        Ok(())
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if !self.in_place {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Windows' own messages don't say which file they're about.
pub(crate) fn naming(path: &Path) -> impl Fn(io::Error) -> io::Error {
    move |e| io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

fn read(path: &Path) -> Result<Vec<u8>, StoreError> {
    fs::read(path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => StoreError::Missing(path.into()),
        _ => StoreError::Io(naming(path)(e)),
    })
}

fn refuse_existing(path: &Path) -> Result<(), StoreError> {
    match path.symlink_metadata() {
        Ok(_) => Err(StoreError::Exists(path.into())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(StoreError::Io(naming(path)(e))),
    }
}

/// The backup beside a vault, if there is one. Only looks for it and never opens it.
pub(crate) fn backup(vault: &Path) -> Result<Option<PathBuf>, StoreError> {
    match refuse_existing(&vault.with_extension("bak")) {
        Ok(()) => Ok(None),
        Err(StoreError::Exists(backup)) => Ok(Some(backup)),
        Err(e) => Err(e),
    }
}

/// A vault called `x.bak` would be its own backup, and a password change would delete it.
fn check_name(path: &Path) -> Result<(), StoreError> {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("bak") || e.eq_ignore_ascii_case("tmp")) {
        let e = io::Error::new(
            io::ErrorKind::InvalidInput,
            "a vault's name can't end in .bak or .tmp; copy it to another name",
        );
        return Err(StoreError::Io(naming(path)(e)));
    }
    Ok(())
}

fn hash(raw: &[u8]) -> [u8; 32] {
    Sha256::digest(raw).into()
}

#[cfg(test)]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use ferrokey_core::entry::Entry;
    use tempfile::{TempDir, tempdir};

    use super::*;

    const PW: &str = "pässwörd 🔑 1";
    const FAST: KdfParams = KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 };
    const FILE_SHARE_READ_ONLY: u32 = 1;

    fn store_with(title: &str) -> (TempDir, Store) {
        let dir = tempdir().unwrap();
        let mut s = Store::create(&dir.path().join("vault.fkv"), PW, FAST).unwrap();
        s.change(|d| d.entries.push(Entry::new(title, 1))).unwrap();
        (dir, s)
    }

    fn add(s: &mut Store, title: &str) -> Result<(), StoreError> {
        s.change(|d| d.entries.push(Entry::new(title, 1)))
    }

    fn titles(d: &VaultData) -> Vec<&str> {
        d.entries.iter().map(|e| e.title.as_str()).collect()
    }

    /// Every file in the folder with its bytes: what's on disk, exactly.
    fn files(dir: &TempDir) -> Vec<(String, Vec<u8>)> {
        let mut all: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|f| f.unwrap())
            .filter(|f| f.path().is_file())
            .map(|f| (f.file_name().into_string().unwrap(), fs::read(f.path()).unwrap()))
            .collect();
        all.sort();
        all
    }

    fn names(dir: &TempDir) -> Vec<String> {
        files(dir).into_iter().map(|(name, _)| name).collect()
    }

    /// Open the way a backup program might: others can read, but not replace or delete.
    fn hold(path: &Path) -> File {
        OpenOptions::new().read(true).share_mode(FILE_SHARE_READ_ONLY).open(path).unwrap()
    }

    #[test]
    fn change_is_saved_and_backed_up() {
        let (dir, mut s) = store_with("A");
        assert_eq!(
            s.change(|d| {
                d.entries.push(Entry::new("B", 1));
                7
            })
            .unwrap(),
            7
        );
        assert_eq!(titles(s.data()), ["A", "B"]);
        assert_eq!(titles(Store::open(&dir.path().join("vault.fkv"), PW).unwrap().data()), ["A", "B"]);
        let bak = OpenVault::open(&fs::read(dir.path().join("vault.bak")).unwrap(), PW).unwrap();
        assert_eq!(titles(&bak.data), ["A"]);
        assert_eq!(names(&dir), ["vault.bak", "vault.fkv"]);
    }

    #[test]
    fn unchanged_data_is_not_written() {
        let (dir, mut s) = store_with("A");
        let before = files(&dir);
        s.change(|_| ()).unwrap();
        s.change(|d| {
            let e = d.entries.pop().unwrap();
            d.entries.push(e)
        })
        .unwrap();
        assert_eq!(files(&dir), before);
    }

    #[test]
    fn failed_save_changes_nothing() {
        // Make the temp path unusable: a folder named vault.tmp.
        let (dir, mut s) = store_with("A");
        fs::create_dir(dir.path().join("vault.tmp")).unwrap();
        let before = files(&dir);
        assert!(matches!(s.change(|d| d.entries.clear()), Err(StoreError::Io(_))));
        assert_eq!(s.data().entries.len(), 1);
        assert_eq!(files(&dir), before);
        // Once the trouble is over, the same store saves again.
        fs::remove_dir(dir.path().join("vault.tmp")).unwrap();
        add(&mut s, "B").unwrap();
        assert_eq!(titles(Store::open(&dir.path().join("vault.fkv"), PW).unwrap().data()), ["A", "B"]);
    }

    #[test]
    fn a_backup_that_cant_be_made_stops_the_save() {
        // The new backup can't be written.
        let (dir, mut s) = store_with("A");
        let temp = dir.path().join("vault.bak.tmp");
        fs::create_dir(&temp).unwrap();
        let before = files(&dir);
        assert!(matches!(add(&mut s, "B"), Err(StoreError::Io(_))));
        assert_eq!((titles(s.data()), files(&dir)), (vec!["A"], before.clone()));
        fs::remove_dir(&temp).unwrap();

        // The old backup can't be replaced.
        let held = hold(&dir.path().join("vault.bak"));
        let e = add(&mut s, "B").unwrap_err();
        assert!(matches!(e, StoreError::Io(_)) && e.to_string().contains("vault.bak"), "{e}");
        assert_eq!((titles(s.data()), files(&dir)), (vec!["A"], before));
        drop(held);
        add(&mut s, "B").unwrap();
    }

    #[test]
    fn a_write_that_fails_after_the_file_was_opened_leaves_nothing_behind() {
        // Like a full disk: the file can be opened, but its bytes are locked, so writing them fails.
        for name in ["vault.tmp", "vault.bak.tmp"] {
            let (dir, mut s) = store_with("A");
            let before = files(&dir);
            let temp = dir.path().join(name);
            fs::write(&temp, "leftover").unwrap();
            let held = File::open(&temp).unwrap();
            held.lock().unwrap();
            assert!(matches!(add(&mut s, "B"), Err(StoreError::Io(_))), "{name}");
            assert_eq!((titles(s.data()), files(&dir)), (vec!["A"], before), "{name}");
            drop(held);
            add(&mut s, "B").unwrap();
        }
    }

    #[test]
    fn two_stores_saving_at_once_lose_nothing() {
        const EACH: usize = 20;
        let (dir, s) = store_with("A");
        let path = dir.path().join("vault.fkv");
        drop(s);
        std::thread::scope(|scope| {
            for thread in 0..2 {
                let path = &path;
                scope.spawn(move || {
                    let mut s = Store::open(path, PW).unwrap();
                    for i in 0..EACH {
                        // The other one was first: try again.
                        let saved = (0..10_000).any(|_| add(&mut s, &format!("{thread}/{i}")).is_ok());
                        assert!(saved);
                    }
                });
            }
        });
        let s = Store::open(&path, PW).unwrap();
        let mut all = titles(s.data());
        all.sort();
        all.dedup();
        assert_eq!((all.len(), s.data().entries.len()), (1 + 2 * EACH, 1 + 2 * EACH));
        assert_eq!(names(&dir), ["vault.bak", "vault.fkv"]);
    }

    #[test]
    fn a_vault_that_cant_be_replaced_stays_as_it_was() {
        let (dir, mut s) = store_with("A");
        let path = dir.path().join("vault.fkv");
        let before = fs::read(&path).unwrap();
        let held = hold(&path);
        let e = add(&mut s, "B").unwrap_err();
        assert!(matches!(e, StoreError::Io(_)) && e.to_string().contains("vault.fkv"), "{e}");
        assert_eq!(titles(s.data()), ["A"]);
        assert_eq!(fs::read(&path).unwrap(), before);
        // The backup was already renewed: a complete vault, the same as the current one.
        assert_eq!(fs::read(dir.path().join("vault.bak")).unwrap(), before);
        assert_eq!(names(&dir), ["vault.bak", "vault.fkv"]);
        drop(held);
        add(&mut s, "B").unwrap();
    }

    #[test]
    fn leftovers_of_a_crash_dont_stop_saves() {
        let (dir, mut s) = store_with("A");
        for name in ["vault.tmp", "vault.bak.tmp"] {
            fs::write(dir.path().join(name), vec![b'x'; 100_000]).unwrap();
        }
        add(&mut s, "B").unwrap();
        assert_eq!(names(&dir), ["vault.bak", "vault.fkv"]);
        assert_eq!(titles(Store::open(&dir.path().join("vault.fkv"), PW).unwrap().data()), ["A", "B"]);
        assert!(OpenVault::open(&fs::read(dir.path().join("vault.bak")).unwrap(), PW).is_ok());
    }

    #[test]
    fn file_changed_by_another_program_is_not_overwritten() {
        let (dir, mut a) = store_with("A");
        let mut b = Store::open(&dir.path().join("vault.fkv"), PW).unwrap();
        add(&mut b, "B").unwrap();
        let before = files(&dir);
        assert!(matches!(a.change(|d| d.entries.clear()), Err(StoreError::ChangedOutside)));
        assert_eq!(titles(a.data()), ["A", "B"]); // reloaded, nothing lost
        assert_eq!(files(&dir), before);
        // Now it's known, so the next change goes through.
        add(&mut a, "C").unwrap();
        assert_eq!(titles(a.data()), ["A", "B", "C"]);
    }

    #[test]
    fn a_change_during_the_save_is_noticed() {
        let path = |dir: &TempDir| dir.path().join("vault.fkv");
        let sealed = |s: &Store, title: &str| {
            let mut v = s.vault.reopen(&fs::read(&s.path).unwrap()).unwrap();
            v.data.entries.push(Entry::new(title, 1));
            v.seal().unwrap()
        };
        // Before the backup is made.
        let (dir, mut a) = store_with("A");
        let ours = sealed(&a, "ours");
        fs::write(path(&dir), sealed(&a, "theirs")).unwrap();
        let before = files(&dir);
        assert!(matches!(a.prepare(&ours), Err(StoreError::ChangedOutside)));
        assert_eq!((titles(a.data()), files(&dir)), (vec!["A", "theirs"], before));

        // Between making the backup and swapping the new file in.
        let (dir, mut a) = store_with("A");
        let ours = a.prepare(&sealed(&a, "ours")).unwrap();
        let theirs = sealed(&a, "theirs");
        fs::write(path(&dir), &theirs).unwrap();
        assert!(matches!(a.swap(ours), Err(StoreError::ChangedOutside)));
        assert_eq!(titles(a.data()), ["A", "theirs"]);
        assert_eq!(fs::read(path(&dir)).unwrap(), theirs);
        assert_eq!(names(&dir), ["vault.bak", "vault.fkv"]);
    }

    #[test]
    fn a_file_lost_or_damaged_during_the_save_is_left_alone() {
        for theirs in [None, Some(b"rubbish")] {
            let (dir, mut s) = store_with("A");
            let path = dir.path().join("vault.fkv");
            let known = fs::read(&path).unwrap();
            let sealed = s.vault.seal().unwrap();
            let ours = s.prepare(&sealed).unwrap();
            match theirs {
                None => fs::remove_file(&path).unwrap(),
                Some(bytes) => fs::write(&path, bytes).unwrap(),
            }
            let e = s.swap(ours).unwrap_err();
            assert!(matches!((theirs, &e), (None, StoreError::Missing(_)) | (Some(_), StoreError::Vault(_))), "{e:?}");
            assert_eq!(titles(s.data()), ["A"]);
            let mut left = vec![("vault.bak".to_string(), known)];
            left.extend(theirs.map(|b| ("vault.fkv".to_string(), b.to_vec())));
            assert_eq!(files(&dir), left);
        }
    }

    #[test]
    fn a_missing_file_is_not_recreated() {
        let (dir, mut s) = store_with("A");
        fs::remove_file(dir.path().join("vault.fkv")).unwrap();
        let before = files(&dir);
        assert!(matches!(add(&mut s, "B"), Err(StoreError::Missing(_))));
        assert!(matches!(s.change(|_| ()), Err(StoreError::Missing(_))));
        assert!(matches!(s.refresh(), Err(StoreError::Missing(_))));
        assert!(matches!(s.change_password("new"), Err(StoreError::Missing(_))));
        assert!(matches!(Store::open(&dir.path().join("vault.fkv"), PW), Err(StoreError::Missing(_))));
        assert_eq!((titles(s.data()), files(&dir)), (vec!["A"], before));
    }

    #[test]
    fn refresh_loads_outside_changes() {
        let (dir, mut a) = store_with("A");
        assert!(!a.refresh().unwrap());
        let mut b = Store::open(&dir.path().join("vault.fkv"), PW).unwrap();
        add(&mut b, "B").unwrap();
        assert!(a.refresh().unwrap());
        assert_eq!(titles(a.data()), ["A", "B"]);
        assert!(!a.refresh().unwrap());
    }

    #[test]
    fn a_file_that_no_longer_opens_is_an_error_and_is_left_alone() {
        let (dir, mut a) = store_with("A");
        let path = dir.path().join("vault.fkv");
        let good = fs::read(&path).unwrap();
        let mut b = Store::open(&path, PW).unwrap();
        b.change_password("another one").unwrap();
        let (other_password, cut_off) = (fs::read(&path).unwrap(), &good[..good.len() / 2]);
        let mut flipped = good.clone();
        *flipped.last_mut().unwrap() ^= 1;
        for bad in [&other_password[..], &flipped, cut_off, b"rubbish", b""] {
            fs::write(&path, bad).unwrap();
            for _ in 0..2 {
                assert!(matches!(a.refresh(), Err(StoreError::Vault(_))));
                assert!(matches!(add(&mut a, "B"), Err(StoreError::Vault(_))));
                assert!(matches!(a.change_password("new"), Err(StoreError::Vault(_))));
            }
            assert_eq!(titles(a.data()), ["A"]);
            assert_eq!(fs::read(&path).unwrap(), bad);
        }
        // The file we knew comes back.
        fs::write(&path, good).unwrap();
        assert!(!a.refresh().unwrap());
        add(&mut a, "B").unwrap();
    }

    #[test]
    fn a_panic_in_the_change_changes_nothing() {
        let (dir, mut s) = store_with("A");
        let before = files(&dir);
        let caught = catch_unwind(AssertUnwindSafe(|| {
            s.change(|d| {
                d.entries.clear();
                panic!("on purpose");
            })
        }));
        assert!(caught.is_err());
        assert_eq!((titles(s.data()), files(&dir)), (vec!["A"], before));
        add(&mut s, "B").unwrap();
        assert_eq!(titles(Store::open(&dir.path().join("vault.fkv"), PW).unwrap().data()), ["A", "B"]);
    }

    #[test]
    fn password_change_retires_the_old_one() {
        let (dir, mut s) = store_with("A");
        let path = dir.path().join("vault.fkv");
        s.change_password(" new 🔑 ").unwrap();
        assert!(matches!(Store::open(&path, PW), Err(StoreError::Vault(VaultError::WrongPassword))));
        assert_eq!(titles(Store::open(&path, " new 🔑 ").unwrap().data()), ["A"]);
        assert_eq!(names(&dir), ["vault.fkv"]);
        assert!(s.verify_password(" new 🔑 ").unwrap() && !s.verify_password(PW).unwrap());
        // The next backup opens with the new password too.
        add(&mut s, "B").unwrap();
        assert!(OpenVault::open(&fs::read(dir.path().join("vault.bak")).unwrap(), " new 🔑 ").is_ok());
    }

    #[test]
    fn a_failed_password_change_keeps_the_old_one() {
        let (dir, mut s) = store_with("A");
        let path = dir.path().join("vault.fkv");
        let before = files(&dir);
        for blocked in ["vault.tmp", "vault.bak.tmp"] {
            fs::create_dir(dir.path().join(blocked)).unwrap();
            assert!(matches!(s.change_password("new"), Err(StoreError::Io(_))));
            fs::remove_dir(dir.path().join(blocked)).unwrap();
        }
        assert_eq!(files(&dir), before);
        let held = hold(&path);
        assert!(matches!(s.change_password("new"), Err(StoreError::Io(_))));
        drop(held);
        assert!(s.verify_password(PW).unwrap());
        assert_eq!(names(&dir), ["vault.bak", "vault.fkv"]);
        // Memory and file still belong together.
        add(&mut s, "B").unwrap();
        assert_eq!(titles(Store::open(&path, PW).unwrap().data()), ["A", "B"]);
    }

    #[test]
    fn password_change_never_overwrites_outside_changes() {
        let (dir, mut a) = store_with("A");
        let mut b = Store::open(&dir.path().join("vault.fkv"), PW).unwrap();
        add(&mut b, "B").unwrap();
        let before = files(&dir);
        assert!(matches!(a.change_password("new"), Err(StoreError::ChangedOutside)));
        assert_eq!((titles(a.data()), files(&dir)), (vec!["A", "B"], before));
        assert!(a.verify_password(PW).unwrap());
    }

    #[test]
    fn a_backup_that_stays_after_a_password_change_is_reported() {
        let (dir, mut s) = store_with("A");
        let bak = dir.path().join("vault.bak");
        let mut held = None;
        // Someone opens the backup right after it's made.
        let e = s.change_password_with("new", |p| {
            held = Some(hold(p));
            fs::remove_file(p)
        });
        let e = e.unwrap_err();
        assert!(matches!(&e, StoreError::OldBackupLeft(p, _) if *p == bak), "{e:?}");
        assert!(e.to_string().contains("was changed") && e.to_string().contains("vault.bak"), "{e}");
        // The change stands, on disk and here.
        assert!(s.verify_password("new").unwrap());
        assert!(Store::open(&dir.path().join("vault.fkv"), "new").is_ok());
        assert!(OpenVault::open(&fs::read(&bak).unwrap(), PW).is_ok());
        // The next save replaces the old backup.
        drop(held);
        add(&mut s, "B").unwrap();
        assert!(OpenVault::open(&fs::read(&bak).unwrap(), PW).is_err());
    }

    #[test]
    fn create_never_replaces_anything() {
        let (dir, s) = store_with("A");
        let path = dir.path().join("vault.fkv");
        drop(s);
        let before = files(&dir);
        assert!(matches!(Store::create(&path, PW, FAST), Err(StoreError::Exists(p)) if p == path));
        assert_eq!(files(&dir), before);
        // Only the backup is left: the next save would replace the last copy of the logins.
        fs::remove_file(&path).unwrap();
        let bak = dir.path().join("vault.bak");
        assert!(matches!(Store::create(&path, PW, FAST), Err(StoreError::Exists(p)) if p == bak));
        assert_eq!(names(&dir), ["vault.bak"]);
    }

    #[test]
    fn create_makes_the_folder_and_leaves_nothing_when_it_fails() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a").join("b").join("vault.fkv");
        Store::create(&path, PW, FAST).unwrap();
        assert!(Store::open(&path, PW).unwrap().data().entries.is_empty());
        assert!(!path.with_extension("tmp").exists() && !path.with_extension("bak").exists());

        let path = dir.path().join("vault.fkv");
        fs::create_dir(path.with_extension("tmp")).unwrap();
        assert!(matches!(Store::create(&path, PW, FAST), Err(StoreError::Io(_))));
        assert!(!path.exists());
    }

    #[test]
    fn a_backup_is_not_used_as_the_vault() {
        // Its own backup and temp file would have the same name, and a password change would delete it.
        let (dir, _s) = store_with("A");
        add(&mut Store::open(&dir.path().join("vault.fkv"), PW).unwrap(), "B").unwrap();
        fs::copy(dir.path().join("vault.bak"), dir.path().join("other.TMP")).unwrap();
        let before = files(&dir);
        for name in ["vault.bak", "VAULT.BAK", "other.TMP"] {
            assert!(matches!(Store::open(&dir.path().join(name), PW), Err(StoreError::Io(_))), "{name}");
        }
        assert!(matches!(Store::create(&dir.path().join("new.bak"), PW, FAST), Err(StoreError::Io(_))));
        assert_eq!(files(&dir), before);
    }

    #[test]
    fn nobody_else_can_write_the_temporary_file() {
        let dir = tempdir().unwrap();
        let (tmp, target) = (dir.path().join("vault.tmp"), dir.path().join("vault.fkv"));
        let t = Temp::write(tmp.clone(), b"ours").unwrap();
        assert!(File::create(&tmp).is_err());
        // One that couldn't be opened isn't ours to delete.
        assert!(Temp::write(tmp.clone(), b"theirs").is_err());
        assert_eq!(fs::read(&tmp).unwrap(), b"ours");
        t.replace(&target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"ours");
        assert!(!tmp.exists());
    }

    #[test]
    fn no_secret_in_files_or_debug() {
        let (dir, mut s) = store_with("A");
        s.change(|d| {
            d.entries[0].password = "zebra-secret".into();
            d.entries[0].notes = "zebra-notes".into();
        })
        .unwrap();
        add(&mut s, "B").unwrap();
        // Also while a save is under way.
        let sealed = s.vault.seal().unwrap();
        let _ours = s.prepare(&sealed).unwrap();
        assert_eq!(names(&dir), ["vault.bak", "vault.fkv", "vault.tmp"]);
        for (name, bytes) in files(&dir) {
            assert!(!bytes.windows(5).any(|w| w == b"zebra"), "{name}");
        }
        assert!(!format!("{s:?}").contains("zebra"));
    }
}
