//! Two-way sync with the phone app.
//!
//! The phone keeps its own encrypted copy of the vault. The PC reads that copy,
//! merges both sides login by login, saves the result here and writes it back.
//! Merging needs the vault key, so it only happens while ferrokey is unlocked;
//! only encrypted bytes ever cross the cable.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::adb::{Adb, Probe};
use crate::entry::{Entry, now_secs};
use crate::vault::{Deleted, Vault, VaultData};

// ---------------------------------------------------------------- merging

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// Logins added, changed or removed on this PC because of the phone.
    pub from_phone: usize,
    /// The same, the other way round.
    pub to_phone: usize,
    /// Logins edited on both sides: the newer one won, the other was kept as a copy.
    pub conflicts: usize,
}

/// Same login details? Ignores times and the fields only the PC uses.
fn same_login(a: &Entry, b: &Entry) -> bool {
    a.title == b.title
        && a.username == b.username
        && a.email == b.email
        && a.password == b.password
        && a.urls == b.urls
        && a.notes == b.notes
        && a.totp == b.totp
        && a.group == b.group
}

/// The phone can't edit linked programs or the auto-type sequence, so those always
/// come from the PC: linking a program here never competes with an edit over there.
fn keep_pc_fields(winner: &mut Entry, pc: &Entry) {
    winner.rules = pc.rules.clone();
    winner.sequence = pc.sequence.clone();
    winner.source = pc.source.clone();
    winner.created = pc.created;
}

/// Merge the phone's vault into `pc`. For each login the newest edit (or deletion) wins.
/// `last_sync` is when both sides were last identical; a login edited on both sides
/// since then keeps the losing version as a separate "(… copy)" login.
pub fn merge(pc: &mut VaultData, phone: &VaultData, last_sync: Option<i64>) -> Report {
    let mut rep = Report::default();

    let mut deleted: BTreeMap<Uuid, i64> = BTreeMap::new();
    for d in pc.deleted.iter().chain(&phone.deleted) {
        let t = deleted.entry(d.id).or_insert(d.time);
        *t = (*t).max(d.time);
    }
    let is_deleted = |e: &Entry| deleted.get(&e.id).is_some_and(|t| *t >= e.modified);

    let theirs: HashMap<Uuid, &Entry> = phone.entries.iter().map(|e| (e.id, e)).collect();
    let ours: HashSet<Uuid> = pc.entries.iter().map(|e| e.id).collect();
    let mut out: Vec<Entry> = Vec::with_capacity(pc.entries.len());
    let mut copies: Vec<Entry> = Vec::new();

    for mine in std::mem::take(&mut pc.entries) {
        let Some(&other) = theirs.get(&mine.id) else {
            // Only here: new on the PC, or deleted on the phone.
            if is_deleted(&mine) {
                rep.from_phone += 1;
            } else {
                rep.to_phone += 1;
                out.push(mine);
            }
            continue;
        };
        if same_login(&mine, other) {
            let mut e = mine;
            if e.rules != other.rules || e.sequence != other.sequence {
                rep.to_phone += 1;
            }
            e.modified = e.modified.max(other.modified);
            out.push(e);
            continue;
        }
        // Same second on both sides: any rule works as long as it always picks the same one.
        let phone_wins = (other.modified, &other.password, &other.title) > (mine.modified, &mine.password, &mine.title);
        let both_edited = last_sync.is_some_and(|t| mine.modified > t && other.modified > t);
        let (mut win, lose, side) = if phone_wins {
            rep.from_phone += 1;
            (other.clone(), &mine, "PC")
        } else {
            rep.to_phone += 1;
            (mine.clone(), other, "phone")
        };
        keep_pc_fields(&mut win, &mine);
        if both_edited {
            rep.conflicts += 1;
            let mut c = lose.clone();
            c.id = Uuid::new_v4();
            c.title = format!("{} ({side} copy)", lose.title);
            c.rules.clear(); // the original keeps the links
            c.source = None; // and stays the one a re-import updates
            c.modified = now_secs();
            copies.push(c);
        }
        out.push(win);
    }

    for e in phone.entries.iter().filter(|e| !ours.contains(&e.id)) {
        // Only on the phone: new there, or deleted here.
        if is_deleted(e) {
            rep.to_phone += 1;
        } else {
            rep.from_phone += 1;
            out.push(e.clone());
        }
    }

    out.append(&mut copies);
    // Edited after being deleted on the other side: the login lives on, so forget the deletion.
    for e in &out {
        deleted.remove(&e.id);
    }
    pc.entries = out;
    pc.deleted = deleted.into_iter().map(|(id, time)| Deleted { id, time }).collect();
    rep
}

// ---------------------------------------------------------------- what we remember per phone

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Seen {
    /// SHA-256 of the phone's file and of the PC's file when they last matched.
    phone: String,
    pc: String,
    time: i64,
    vault: PathBuf,
}

fn state_path() -> Option<PathBuf> {
    crate::config::data_dir().map(|d| d.join("phone-sync.json"))
}

fn load_state() -> BTreeMap<String, Seen> {
    state_path()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn remember(serial: &str, s: Seen) -> Result<()> {
    let p = state_path().context("no app data folder")?;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut all = load_state();
    all.insert(serial.to_string(), s);
    std::fs::write(p, serde_json::to_vec_pretty(&all)?)?;
    Ok(())
}

pub fn sha256_hex(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(b).iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------- the three steps of one sync

/// Step 1's result: what's on the phone.
pub enum Pulled {
    /// The phone app isn't installed.
    NoApp,
    /// Installed, but it never ran, so it has no folder to put the vault in.
    NeverOpened,
    /// Nothing changed on either side since the last sync.
    UpToDate,
    Ready(Job),
}

pub struct Job {
    pub serial: String,
    /// The phone's vault file. None = it has none yet.
    pub file: Option<Vec<u8>>,
    /// The phone's file is exactly what it was after the last sync: nothing to lose on it.
    pub unchanged: bool,
    pub last_sync: Option<i64>,
    started: i64,
}

/// Step 1: look at the phone. Slow (USB); needs no vault key.
pub fn pull(adb: &Adb, serial: &str, vault: &Path) -> Result<Pulled> {
    let started = now_secs();
    let seen = load_state().remove(serial).filter(|s| s.vault == vault);
    let hash = match adb.probe(serial)? {
        Probe::NoApp => return Ok(Pulled::NoApp),
        Probe::NeverOpened => return Ok(Pulled::NeverOpened),
        Probe::NoVault => None,
        Probe::Vault(h) => Some(h),
    };
    let known = seen.as_ref().filter(|s| Some(&s.phone) == hash.as_ref());
    if let Some(s) = known
        && sha256_hex(&std::fs::read(vault).context("reading the vault")?) == s.pc
    {
        return Ok(Pulled::UpToDate);
    }
    let file = if hash.is_some() { Some(adb.pull(serial)?) } else { None };
    // Edited between the two steps? Then what we pulled isn't the file we know.
    let unchanged = known.is_some() && file.as_deref().map(sha256_hex) == hash;
    Ok(Pulled::Ready(Job { serial: serial.into(), file, unchanged, last_sync: seen.map(|s| s.time), started }))
}

/// Step 2: merge the phone's file into the open vault and save it if anything changed.
/// Returns whether the phone needs the result, and what happened.
pub fn apply(v: &mut Vault, file: Option<&[u8]>, unchanged: bool, last_sync: Option<i64>) -> Result<(bool, Report)> {
    let Some(file) = file else {
        return Ok((true, Report { to_phone: v.data.entries.len(), ..Default::default() }));
    };
    let Some((phone, current_key)) = v.open_other(file)? else {
        if unchanged {
            return Ok((true, Report::default())); // our own older file: safe to replace
        }
        bail!("the phone has a different vault (or another master password), so nothing was changed");
    };
    let before = v.data.clone();
    let rep = merge(&mut v.data, &phone, last_sync);
    if v.data != before
        && let Err(e) = v.save()
    {
        v.data = before;
        return Err(e);
    }
    let same = current_key && v.data.same_contents(&phone);
    Ok((!same, rep))
}

/// Step 3: put the merged vault on the phone (if needed) and remember this state.
/// Slow (USB); needs no vault key. False = the phone's vault changed meanwhile: sync again.
pub fn push(adb: &Adb, job: &Job, vault: &Path, needed: bool) -> Result<bool> {
    let pc_bytes = std::fs::read(vault).context("reading the vault")?;
    let old = job.file.as_deref().map(sha256_hex);
    let pc = sha256_hex(&pc_bytes);
    let phone = if needed {
        if !adb.replace(&job.serial, &pc_bytes, old.as_deref())? {
            return Ok(false);
        }
        pc.clone()
    } else {
        old.unwrap_or_default()
    };
    remember(&job.serial, Seen { phone, pc, time: job.started, vault: vault.to_path_buf() })?;
    Ok(true)
}

/// "Phone synced: 2 logins from the phone, 1 login to the phone"
pub fn describe(rep: &Report) -> String {
    let n = |c: usize| format!("{c} login{}", if c == 1 { "" } else { "s" });
    let mut parts = Vec::new();
    if rep.from_phone > 0 {
        parts.push(format!("{} from the phone", n(rep.from_phone)));
    }
    if rep.to_phone > 0 {
        parts.push(format!("{} to the phone", n(rep.to_phone)));
    }
    let mut s = if parts.is_empty() { "Phone synced".into() } else { format!("Phone synced: {}", parts.join(", ")) };
    if rep.conflicts > 0 {
        s.push_str(&format!(". {} changed on both, the older version was kept as a copy", n(rep.conflicts)));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::MatchRule;

    fn e(id: u128, title: &str, pw: &str, modified: i64) -> Entry {
        let mut e = Entry::new(title);
        e.id = Uuid::from_u128(id);
        e.password = pw.into();
        e.created = 1;
        e.modified = modified;
        e
    }
    fn vault(entries: Vec<Entry>, deleted: &[(u128, i64)]) -> VaultData {
        let mut d = VaultData::default();
        d.entries = entries;
        d.deleted = deleted.iter().map(|&(id, time)| Deleted { id: Uuid::from_u128(id), time }).collect();
        d
    }
    fn titles(d: &VaultData) -> Vec<String> {
        let mut t: Vec<String> = d.entries.iter().map(|e| format!("{}={}", e.title, e.password)).collect();
        t.sort();
        t
    }
    fn rule() -> MatchRule {
        MatchRule { exe: Some("a.exe".into()), title: None }
    }

    #[test]
    fn edits_and_additions_go_both_ways() {
        let mut pc = vault(vec![e(1, "A", "new", 20), e(2, "B", "old", 10), e(3, "PC only", "x", 15)], &[]);
        let phone = vault(vec![e(1, "A", "old", 10), e(2, "B", "new", 20), e(4, "Phone only", "y", 15)], &[]);
        let r = merge(&mut pc, &phone, Some(12));
        assert_eq!(titles(&pc), ["A=new", "B=new", "PC only=x", "Phone only=y"]);
        assert_eq!(r, Report { from_phone: 2, to_phone: 2, conflicts: 0 });
        // Syncing again changes nothing.
        let again = pc.clone();
        assert_eq!(merge(&mut pc, &again, Some(30)), Report::default());
        assert_eq!(pc, again);
    }

    #[test]
    fn deletes_go_both_ways_and_stay_deleted() {
        let mut pc = vault(vec![e(2, "B", "b", 10)], &[(1, 20)]);
        let phone = vault(vec![e(1, "A", "a", 10)], &[(2, 20)]);
        let r = merge(&mut pc, &phone, Some(15));
        assert!(pc.entries.is_empty());
        assert_eq!((r.from_phone, r.to_phone, pc.deleted.len()), (1, 1, 2));
        // An old copy of the phone's file doesn't bring them back.
        let old = vault(vec![e(1, "A", "a", 10), e(2, "B", "b", 10)], &[]);
        merge(&mut pc, &old, Some(25));
        assert!(pc.entries.is_empty());
    }

    #[test]
    fn edit_after_delete_keeps_the_login() {
        let mut pc = vault(vec![], &[(1, 20)]);
        merge(&mut pc, &vault(vec![e(1, "A", "newer", 30)], &[]), Some(15));
        assert_eq!(titles(&pc), ["A=newer"]);
        assert!(pc.deleted.is_empty());
    }

    #[test]
    fn edited_on_both_sides_keeps_both() {
        let mut pc = vault(vec![e(1, "A", "pc", 20)], &[]);
        pc.entries[0].rules.push(rule());
        let r = merge(&mut pc, &vault(vec![e(1, "A", "phone", 30)], &[]), Some(10));
        assert_eq!(titles(&pc), ["A (PC copy)=pc", "A=phone"]);
        assert_eq!(r.conflicts, 1);
        let find = |t: &str| pc.entries.iter().find(|e| e.title == t).unwrap();
        assert_eq!((find("A").id, find("A").rules.len()), (Uuid::from_u128(1), 1));
        assert!(find("A (PC copy)").rules.is_empty());
    }

    #[test]
    fn linking_a_program_never_beats_a_phone_edit() {
        let mut pc = vault(vec![e(1, "A", "old", 10)], &[]);
        pc.entries[0].rules.push(rule());
        merge(&mut pc, &vault(vec![e(1, "A", "new", 20)], &[]), Some(15));
        assert_eq!((pc.entries[0].password.as_str(), pc.entries[0].rules.len()), ("new", 1));
    }

    #[test]
    fn apply_after_password_change_and_foreign_vault() {
        let dir = std::env::temp_dir().join(format!("fk-sync-{}", Uuid::new_v4()));
        let fast = crate::vault::KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 };
        let (pc_path, phone_path, other_path) = (dir.join("pc.fkv"), dir.join("phone.fkv"), dir.join("other.fkv"));
        let mut pc = Vault::create_with(&pc_path, "first password", fast).unwrap();
        pc.data.entries.push(e(1, "A", "a", 10));
        pc.save().unwrap();

        // Nothing on the phone yet: it needs our file.
        assert!(apply(&mut pc, None, false, None).unwrap().0);
        // Identical file: nothing to push.
        let same = std::fs::read(&pc_path).unwrap();
        assert_eq!(apply(&mut pc, Some(&same), true, Some(5)).unwrap(), (false, Report::default()));

        // The phone edits its copy, then the master password changes here: still merges.
        std::fs::write(&phone_path, &same).unwrap();
        let mut phone = Vault::open(&phone_path, "first password").unwrap();
        phone.data.entries[0].password = "from phone".into();
        phone.data.entries[0].modified = 20;
        phone.save().unwrap();
        pc.change_password("second password").unwrap();
        let edited = std::fs::read(&phone_path).unwrap();
        let (push, r) = apply(&mut pc, Some(&edited), false, Some(15)).unwrap();
        assert!(push);
        assert_eq!(r.from_phone, 1);
        assert_eq!(Vault::open(&pc_path, "second password").unwrap().data.entries[0].password, "from phone");

        // Someone else's vault is never touched, unless we know it's our own old file.
        Vault::create_with(&other_path, "stranger", fast).unwrap();
        let other = std::fs::read(&other_path).unwrap();
        assert!(apply(&mut pc, Some(&other), false, Some(15)).is_err());
        assert!(apply(&mut pc, Some(&other), true, Some(15)).unwrap().0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
