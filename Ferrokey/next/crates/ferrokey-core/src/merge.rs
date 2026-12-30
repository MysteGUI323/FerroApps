//! Merging the PC's and the phone's copies of the vault, login by login.

use std::collections::btree_map::Entry as Slot;
use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entry::{Deleted, Entry, Extra, VaultData};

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
pub(crate) fn same_login(a: &Entry, b: &Entry) -> bool {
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

/// Add the unknown fields only `from` has. A side without one is more likely too old
/// to have it than to have removed it, so neither side's is dropped.
fn keep_unknown(into: &mut Extra, from: &Extra) {
    for (k, v) in from.iter() {
        into.entry(k.clone()).or_insert_with(|| v.clone());
    }
}

/// Merge the phone's vault into `pc`. For each login the newest edit (or deletion) wins.
/// `last_sync` is when both sides were last identical; a login edited on both sides
/// since then keeps the losing version as a separate "(… copy)" login.
pub fn merge(pc: &mut VaultData, phone: &VaultData, last_sync: Option<i64>, now: i64) -> Report {
    let mut rep = Report::default();

    let mut deleted: BTreeMap<Uuid, Deleted> = BTreeMap::new();
    for d in pc.deleted.iter().chain(&phone.deleted) {
        match deleted.entry(d.id) {
            Slot::Vacant(slot) => {
                slot.insert(d.clone());
            }
            Slot::Occupied(mut slot) => {
                let kept = slot.get_mut();
                kept.time = kept.time.max(d.time);
                keep_unknown(&mut kept.extra, &d.extra);
            }
        }
    }
    let is_deleted = |e: &Entry| deleted.get(&e.id).is_some_and(|d| d.time >= e.modified);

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
            let was = mine.extra.clone();
            let mut e = mine;
            keep_unknown(&mut e.extra, &other.extra);
            // Both have a field but disagree: the newer login's value.
            if other.modified > e.modified {
                for (k, v) in other.extra.iter() {
                    e.extra.insert(k.clone(), v.clone());
                }
            }
            if e.extra != was {
                rep.from_phone += 1;
            }
            if e.rules != other.rules || e.sequence != other.sequence || e.extra != other.extra {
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
        keep_unknown(&mut win.extra, &lose.extra);
        if both_edited {
            rep.conflicts += 1;
            let mut c = lose.clone();
            c.id = Uuid::new_v4();
            c.title = format!("{} ({side} copy)", lose.title);
            c.rules.clear(); // the original keeps the links
            c.source = None; // and stays the one a re-import updates
            c.modified = now;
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
    pc.deleted = deleted.into_values().collect();
    keep_unknown(&mut pc.extra, &phone.extra);
    rep
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::MatchRule;

    fn e(id: u128, title: &str, pw: &str, modified: i64) -> Entry {
        let mut e = Entry::new(title, 1);
        e.id = Uuid::from_u128(id);
        e.password = pw.into();
        e.modified = modified;
        e
    }
    fn gone(id: u128, time: i64) -> Deleted {
        Deleted { id: Uuid::from_u128(id), time, ..Default::default() }
    }
    fn vault(entries: Vec<Entry>, deleted: &[(u128, i64)]) -> VaultData {
        let deleted = deleted.iter().map(|&(id, time)| gone(id, time)).collect();
        VaultData { entries, deleted, ..Default::default() }
    }
    fn titles(d: &VaultData) -> Vec<String> {
        let mut t: Vec<String> = d.entries.iter().map(|e| format!("{}={}", e.title, e.password)).collect();
        t.sort();
        t
    }
    fn rule() -> MatchRule {
        MatchRule { exe: Some("a.exe".into()), ..Default::default() }
    }
    #[test]
    fn edits_and_additions_go_both_ways() {
        let mut pc = vault(vec![e(1, "A", "new", 20), e(2, "B", "old", 10), e(3, "PC only", "x", 15)], &[]);
        let phone = vault(vec![e(1, "A", "old", 10), e(2, "B", "new", 20), e(4, "Phone only", "y", 15)], &[]);
        let r = merge(&mut pc, &phone, Some(12), 99);
        assert_eq!(titles(&pc), ["A=new", "B=new", "PC only=x", "Phone only=y"]);
        assert_eq!(r, Report { from_phone: 2, to_phone: 2, conflicts: 0 });
        // Syncing again changes nothing.
        let again = pc.clone();
        assert_eq!(merge(&mut pc, &again, Some(30), 99), Report::default());
        assert_eq!(pc, again);
    }

    #[test]
    fn deletes_go_both_ways_and_stay_deleted() {
        let mut pc = vault(vec![e(2, "B", "b", 10)], &[(1, 20)]);
        let phone = vault(vec![e(1, "A", "a", 10)], &[(2, 20)]);
        let r = merge(&mut pc, &phone, Some(15), 99);
        assert!(pc.entries.is_empty());
        assert_eq!((r.from_phone, r.to_phone, pc.deleted.len()), (1, 1, 2));
        // An old copy of the phone's file doesn't bring them back.
        let old = vault(vec![e(1, "A", "a", 10), e(2, "B", "b", 10)], &[]);
        merge(&mut pc, &old, Some(25), 99);
        assert!(pc.entries.is_empty());
    }

    #[test]
    fn edit_after_delete_keeps_the_login() {
        let mut pc = vault(vec![], &[(1, 20)]);
        merge(&mut pc, &vault(vec![e(1, "A", "newer", 30)], &[]), Some(15), 99);
        assert_eq!(titles(&pc), ["A=newer"]);
        assert!(pc.deleted.is_empty());
    }

    #[test]
    fn edited_on_both_sides_keeps_both() {
        let mut pc = vault(vec![e(1, "A", "pc", 20)], &[]);
        pc.entries[0].rules.push(rule());
        let r = merge(&mut pc, &vault(vec![e(1, "A", "phone", 30)], &[]), Some(10), 99);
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
        merge(&mut pc, &vault(vec![e(1, "A", "new", 20)], &[]), Some(15), 99);
        assert_eq!((pc.entries[0].password.as_str(), pc.entries[0].rules.len()), ("new", 1));
    }

    #[test]
    fn a_conflict_copy_is_dated_now_and_is_not_the_import() {
        let mut pc = vault(vec![e(1, "A", "pc", 30)], &[]);
        pc.entries[0].source = Some("import".into());
        merge(&mut pc, &vault(vec![e(1, "A", "phone", 20)], &[]), Some(10), 99);
        assert_eq!(titles(&pc), ["A (phone copy)=phone", "A=pc"]);
        let copy = pc.entries.iter().find(|e| e.password == "phone").unwrap();
        assert_eq!((copy.created, copy.modified, &copy.source), (1, 99, &None));
    }

    #[test]
    fn unknown_fields_are_not_lost_to_the_other_side() {
        for (pc_time, phone_time) in [(30, 20), (20, 30)] {
            for pw in ["pc", "phone"] {
                // `pw` "pc" makes both logins the same, "phone" makes them differ.
                let mut pc = vault(vec![e(1, "A", "pc", pc_time)], &[(2, 5)]);
                let mut phone = vault(vec![e(1, "A", pw, phone_time)], &[(2, 6)]);
                pc.entries[0].extra.insert("mine".into(), 1.into());
                phone.entries[0].extra.insert("theirs".into(), 2.into());
                pc.entries[0].extra.insert("both".into(), "pc".into());
                phone.entries[0].extra.insert("both".into(), "phone".into());
                pc.extra.insert("a".into(), 1.into());
                phone.extra.insert("b".into(), 2.into());
                pc.deleted[0].extra.insert("why".into(), 1.into());
                phone.deleted[0].extra.insert("by".into(), 2.into());
                merge(&mut pc, &phone, None, 99);
                let x = &pc.entries[0].extra;
                assert_eq!((&x["mine"], &x["theirs"]), (&1.into(), &2.into()), "{pc_time} {pw}");
                assert_eq!(x["both"], if pc_time > phone_time { "pc" } else { "phone" }, "{pc_time} {pw}");
                assert!(pc.extra.contains_key("a") && pc.extra.contains_key("b"));
                assert_eq!(pc.deleted.len(), 1);
                assert_eq!(pc.deleted[0].time, 6);
                assert!(pc.deleted[0].extra.contains_key("why") && pc.deleted[0].extra.contains_key("by"));
            }
        }
    }

    #[test]
    fn a_new_unknown_field_is_counted_for_the_side_that_lacked_it() {
        let mut pc = vault(vec![e(1, "A", "a", 10)], &[]);
        let mut phone = pc.clone();
        phone.entries[0].extra.insert("theirs".into(), 2.into());
        assert_eq!(merge(&mut pc, &phone, Some(10), 99), Report { from_phone: 1, to_phone: 0, conflicts: 0 });
        assert_eq!(merge(&mut pc, &vault(vec![e(1, "A", "a", 10)], &[]), Some(10), 99).to_phone, 1);
    }
}
