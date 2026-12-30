//! Bringing logins in from elsewhere.

pub mod protonpass;

pub use protonpass::{ImportError, ImportReport};

use crate::entry::{Entry, VaultData};

/// What an import did with each login. One that was only partly taken is in both `updated` and `kept`.
#[derive(Debug, Default)]
pub struct MergeStats {
    pub added: usize,
    pub updated: usize,
    /// The export had nothing new: the same, or only empty where there's a value here.
    pub unchanged: usize,
    /// The export had something for this login that wasn't taken.
    pub kept: usize,
}

/// Merge imported entries into the vault, so that nothing filled in here is lost unnoticed.
///
/// Entries with the same `source` are the same login, and each is matched by one incoming entry
/// at most. Entries are only matched when it's certain which is which; the rest are added, so the
/// order of the rows never matters. A match only takes the export's values if the export is newer,
/// and never an empty one, except that an empty password or 2FA secret is always filled. Match rules
/// and auto-type sequence are always yours.
pub fn merge(d: &mut VaultData, incoming: Vec<Entry>, now: i64) -> MergeStats {
    let matches = pair(&d.entries, &incoming);
    let mut stats = MergeStats::default();
    for (mut new, found) in incoming.into_iter().zip(matches) {
        let Some(i) = found else {
            // 0 = the export gave no time. Never stored like that.
            for time in [&mut new.created, &mut new.modified] {
                if *time == 0 {
                    *time = now;
                }
            }
            d.entries.push(new);
            stats.added += 1;
            continue;
        };
        let e = &mut d.entries[i];
        let newer = new.modified > e.modified;
        let (changed, left) = take(e, new, newer);
        if changed {
            // Counts as an edit made now, so phone sync doesn't undo it.
            e.touch(now);
            stats.updated += 1;
        }
        if left {
            stats.kept += 1;
        } else if !changed {
            stats.unchanged += 1;
        }
    }
    stats
}

/// For each incoming entry, the index of the login it is, if that's certain.
fn pair(entries: &[Entry], incoming: &[Entry]) -> Vec<Option<usize>> {
    let mut claimed = vec![false; entries.len()];
    let mut matches = vec![None; incoming.len()];
    let same_source = |a: &Entry, b: &Entry| a.source.is_some() && a.source == b.source;

    // Identical ones first, and of those the oldest login. A fill can leave two alike but for their time, and
    // claiming the one just dated now would leave the older one to be overwritten by another row.
    // Newest rows first, so rows that differ only in their time don't depend on their order either.
    let mut newest_first: Vec<usize> = (0..incoming.len()).collect();
    newest_first.sort_by_key(|&r| std::cmp::Reverse(incoming[r].modified));
    for r in newest_first {
        let new = &incoming[r];
        matches[r] = (0..entries.len())
            .filter(|&i| !claimed[i] && same_source(&entries[i], new) && entries[i].same_contents(new))
            .min_by_key(|&i| entries[i].modified);
        if let Some(i) = matches[r] {
            claimed[i] = true;
        }
    }

    // Then by password, then by source alone, each only where there's one row and one login to choose.
    let passes: [fn(&Entry, &Entry) -> bool; 2] = [|a, b| a.password == b.password, |_, _| true];
    for alike in passes {
        for r in 0..incoming.len() {
            let new = &incoming[r];
            if matches[r].is_some() {
                continue;
            }
            let fits = |other: &Entry| same_source(other, new) && alike(other, new);
            let mut logins = (0..entries.len()).filter(|&i| !claimed[i] && fits(&entries[i]));
            let (Some(i), None) = (logins.next(), logins.next()) else { continue };
            let rows = incoming.iter().zip(&matches).filter(|(o, m)| m.is_none() && fits(o)).count();
            if rows == 1 {
                matches[r] = Some(i);
                claimed[i] = true;
            }
        }
    }
    matches
}

/// Take what may be taken from `new`: everything if it's `newer`, though an empty value never
/// replaces one, and otherwise only a password or 2FA secret that's missing here.
/// Returns whether `e` changed, and whether `new` had something that wasn't taken.
fn take(e: &mut Entry, mut new: Entry, newer: bool) -> (bool, bool) {
    let (mut changed, mut left) = (false, false);
    // Swapped, not copied: the replaced secret is wiped along with `new`.
    macro_rules! field {
        ($field:ident, $wanted:expr) => {
            if e.$field != new.$field {
                if $wanted {
                    std::mem::swap(&mut e.$field, &mut new.$field);
                    changed = true;
                } else {
                    left |= !new.$field.is_empty();
                }
            }
        };
    }
    field!(title, newer);
    field!(username, newer && !new.username.is_empty());
    field!(email, newer && !new.email.is_empty());
    field!(urls, newer && !new.urls.is_empty());
    field!(group, newer && !new.group.is_empty());
    field!(password, !new.password.is_empty() && (newer || e.password.is_empty()));
    field!(totp, !new.totp.is_empty() && (newer || e.totp.is_empty()));
    field!(notes, newer && !new.notes.is_empty());
    (changed, left)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::MatchRule;

    fn sample(now: i64) -> Vec<Entry> {
        protonpass::parse("data.json", protonpass::SAMPLE_JSON.as_bytes(), false, now).unwrap().entries
    }

    fn counts(s: MergeStats) -> (usize, usize, usize, usize) {
        (s.added, s.updated, s.unchanged, s.kept)
    }

    fn login(password: &str, totp: &str, notes: &str, modified: i64) -> Entry {
        let mut e = Entry::new("A", 1);
        (e.password, e.totp, e.notes) = (password.into(), totp.into(), notes.into());
        e.source = Some("s".into());
        e.modified = modified;
        e
    }

    fn holding(e: Entry) -> VaultData {
        VaultData { entries: vec![e], ..Default::default() }
    }

    fn csv(rows: &str) -> Vec<Entry> {
        let text = format!("name,username,password,totp,vault,modifyTime\n{rows}");
        protonpass::parse("a.csv", text.as_bytes(), false, 50).unwrap().entries
    }

    fn passwords(d: &VaultData) -> Vec<&str> {
        let mut all: Vec<&str> = d.entries.iter().map(|e| e.password.as_str()).collect();
        all.sort();
        all
    }

    const ONE: &str = "A,u,one,,V,5\n";
    const TWO: &str = "A,u,two,,V,5\n";

    #[test]
    fn reimport_updates_and_keeps_rules() {
        let mut data = VaultData::default();
        assert_eq!(counts(merge(&mut data, sample(10), 10)), (2, 0, 0, 0));
        data.entries[0].rules.push(MatchRule { exe: Some("Discord.exe".into()), ..Default::default() });
        data.entries[0].sequence = Some("{PASSWORD}".into());
        let before = data.clone();

        assert_eq!(counts(merge(&mut data, sample(20), 20)), (0, 0, 2, 0));
        assert!(data == before);
    }

    #[test]
    fn colliding_rows_both_stay() {
        let mut data = VaultData::default();
        assert_eq!(counts(merge(&mut data, csv(&[ONE, TWO].concat()), 100)), (2, 0, 0, 0));
        assert_eq!(passwords(&data), ["one", "two"]);
        let before = data.clone();
        for rows in [[ONE, TWO], [TWO, ONE]] {
            assert_eq!(counts(merge(&mut data, csv(&rows.concat()), 200)), (0, 0, 2, 0));
            assert!(data == before);
        }
    }

    #[test]
    fn a_vault_with_a_collapsed_row_gets_the_other_one_back() {
        for rows in [[ONE, TWO], [TWO, ONE]] {
            let mut data = VaultData::default();
            merge(&mut data, csv(TWO), 100);
            assert_eq!(counts(merge(&mut data, csv(&rows.concat()), 200)), (1, 0, 1, 0));
            assert_eq!(passwords(&data), ["one", "two"]);
        }
    }

    #[test]
    fn rows_with_one_password_find_their_own_login_in_any_order() {
        let (a, b) = ("A,u,pw,first,V,9\n", "A,u,pw,second,V,9\n");
        let mut data = VaultData::default();
        merge(&mut data, csv(&[a, b].concat()), 5);
        let before = data.clone();
        assert_eq!(counts(merge(&mut data, csv(&[b, a].concat()), 6)), (0, 0, 2, 0));
        assert!(data == before);
    }

    #[test]
    fn an_older_export_keeps_the_edit_made_here() {
        for modified in [100, 200] {
            let mut data = holding(login("edited", "", "", 200));
            let before = data.clone();
            let s = merge(&mut data, vec![login("old", "", "", modified)], 300);
            assert_eq!(counts(s), (0, 0, 0, 1));
            assert!(data == before);
        }
    }

    #[test]
    fn a_newer_export_updates_and_keeps_your_rules() {
        let mut here = login("old", "seed", "note", 100);
        here.rules.push(MatchRule { exe: Some("a.exe".into()), ..Default::default() });
        here.sequence = Some("{PASSWORD}".into());
        let id = here.id;
        let mut data = holding(here);
        let s = merge(&mut data, vec![login("new", "seed2", "note2", 200)], 150);
        assert_eq!(counts(s), (0, 1, 0, 0));
        let e = &data.entries[0];
        assert_eq!((e.id, e.password.as_str(), e.totp.as_str(), e.notes.as_str()), (id, "new", "seed2", "note2"));
        // Dated now, not with the export's time.
        assert_eq!((e.modified, e.rules.len(), e.sequence.as_deref()), (150, 1, Some("{PASSWORD}")));

        let before = data.clone();
        let s = merge(&mut data, vec![login("new", "seed2", "note2", 200)], 300);
        assert_eq!(counts(s), (0, 0, 1, 0));
        assert!(data == before);
    }

    #[test]
    fn a_newer_export_never_erases_a_secret() {
        let mut data = holding(login("old", "seed", "note", 100));
        assert_eq!(counts(merge(&mut data, vec![login("new", "", "", 200)], 150)), (0, 1, 0, 0));
        let e = &data.entries[0];
        assert_eq!((e.password.as_str(), e.totp.as_str(), e.notes.as_str()), ("new", "seed", "note"));

        // Only empty values differ: the export has nothing for this login, newer or not.
        let before = data.clone();
        for modified in [0, 200, 900] {
            assert_eq!(counts(merge(&mut data, vec![login("", "", "", modified)], 950)), (0, 0, 1, 0));
            assert!(data == before);
        }
    }

    #[test]
    fn a_newer_export_never_empties_the_other_fields_either() {
        let mut full = login("pw", "", "", 100);
        (full.username, full.email, full.group) = ("u".into(), "u@a.example".into(), "Work".into());
        full.urls = vec!["https://a.example".into()];
        let mut data = holding(full.clone());
        let before = data.clone();
        // Nothing in the export was passed over, so nothing counts as kept.
        assert_eq!(counts(merge(&mut data, vec![login("pw", "", "", 200)], 300)), (0, 0, 1, 0));
        assert!(data == before);

        // Along with something that is taken.
        assert_eq!(counts(merge(&mut data, vec![login("new", "", "", 200)], 300)), (0, 1, 0, 0));
        (full.password, full.modified) = ("new".into(), 300);
        assert!(data.entries[0] == full);
        let before = data.clone();
        assert_eq!(counts(merge(&mut data, vec![login("new", "", "", 200)], 400)), (0, 0, 1, 0));
        assert!(data == before);

        // One that isn't empty still replaces what's here.
        let mut other = login("new", "", "", 500);
        (other.username, other.urls) = ("v".into(), vec!["https://b.example".into()]);
        assert_eq!(counts(merge(&mut data, vec![other], 600)), (0, 1, 0, 0));
        let e = &data.entries[0];
        assert_eq!((e.username.as_str(), e.urls[0].as_str(), e.group.as_str()), ("v", "https://b.example", "Work"));
    }

    #[test]
    fn a_reimport_brings_back_2fa_the_old_app_dropped() {
        let json = br#"{"vaults": {"s": {"name": "V", "items": [{"itemId": "i", "createTime": 10, "modifyTime": 20,
            "data": {"type": "login", "metadata": {"name": "A"}, "content": {"password": "exported"},
              "extraFields": [{"fieldName": "2FA", "type": "totp", "data": {"totpUri": "SEED"}}]}}]}}}"#;
        let export = || protonpass::parse("data.json", json, false, 30).unwrap().entries;
        // What the old app stored: no 2FA. Then edited here.
        let mut old = export().remove(0);
        old.totp.clear();
        old.password = "edited".into();
        old.modified = 100;
        let mut data = holding(old);

        assert_eq!(counts(merge(&mut data, export(), 200)), (0, 1, 0, 1));
        let e = &data.entries[0];
        assert_eq!((e.totp.as_str(), e.password.as_str(), e.modified), ("SEED", "edited", 200));

        let before = data.clone();
        assert_eq!(counts(merge(&mut data, export(), 300)), (0, 0, 0, 1));
        assert!(data == before);
    }

    #[test]
    fn only_an_empty_password_or_2fa_is_filled_from_an_older_export() {
        for modified in [0, 50, 100] {
            let mut data = holding(login("", "", "", 100));
            data.entries[0].username = "mine".into();
            let s = merge(&mut data, vec![login("pw", "seed", "note", modified)], 200);
            assert_eq!(counts(s), (0, 1, 0, 1));
            let e = &data.entries[0];
            assert_eq!((e.password.as_str(), e.totp.as_str(), e.notes.as_str()), ("pw", "seed", ""));
            assert_eq!((e.username.as_str(), e.modified), ("mine", 200));
        }
    }

    #[test]
    fn a_second_2fa_seed_left_in_the_export_is_reported() {
        let json = br#"{"vaults": {"s": {"name": "V", "items": [{"itemId": "i", "modifyTime": 20,
            "data": {"type": "login", "metadata": {"name": "A"}, "content": {"password": "pw"}, "extraFields": [
              {"fieldName": "2FA", "type": "totp", "data": {"totpUri": "ONE"}},
              {"fieldName": "Backup", "type": "totp", "data": {"totpUri": "TWO"}}]}}]}}}"#;
        let export = || protonpass::parse("data.json", json, false, 30).unwrap().entries;
        // As the old app stored it: neither seed.
        let mut old = export().remove(0);
        old.totp.clear();
        old.notes.clear();
        let mut data = holding(old);
        assert_eq!(counts(merge(&mut data, export(), 200)), (0, 1, 0, 1));
        assert_eq!((data.entries[0].totp.as_str(), data.entries[0].notes.as_str()), ("ONE", ""));
    }

    fn orders(rows: &[Entry]) -> Vec<Vec<Entry>> {
        if rows.len() < 2 {
            return vec![rows.to_vec()];
        }
        let mut all = Vec::new();
        for (i, first) in rows.iter().enumerate() {
            let mut rest = rows.to_vec();
            rest.remove(i);
            for mut order in orders(&rest) {
                order.insert(0, first.clone());
                all.push(order);
            }
        }
        all
    }

    fn secrets(d: &VaultData) -> Vec<(&str, &str, i64)> {
        let mut all: Vec<_> = d.entries.iter().map(|e| (e.password.as_str(), e.totp.as_str(), e.modified)).collect();
        all.sort();
        all
    }

    /// In every order of the rows: every row is added beside what's here, and importing again changes nothing.
    fn all_rows_are_added(here: &[Entry], rows: &[Entry]) {
        let expected = VaultData { entries: [here, rows].concat(), ..Default::default() };
        for first in orders(rows) {
            let mut data = VaultData { entries: here.to_vec(), ..Default::default() };
            assert_eq!(counts(merge(&mut data, first, 1000)), (rows.len(), 0, 0, 0));
            assert_eq!(secrets(&data), secrets(&expected));
            let before = data.clone();
            for again in orders(rows) {
                assert_eq!(counts(merge(&mut data, again, 2000)), (0, 0, rows.len(), 0));
                assert!(data == before);
            }
        }
    }

    #[test]
    fn rows_that_cannot_be_told_apart_never_overwrite() {
        let edited = [login("edited", "", "", 200)];
        let (one, two) = (login("one", "", "", 100), login("two", "", "", 300));
        all_rows_are_added(&edited, &[one.clone(), two.clone()]);
        all_rows_are_added(&edited, &[one.clone(), two.clone(), login("three", "", "", 150)]);
        all_rows_are_added(&edited, &[login("one", "seed", "", 100), login("two", "", "", 100)]);
        let here = [login("p", "totp0", "", 200)];
        all_rows_are_added(&here, &[login("p", "totp1", "", 100), login("p", "totp2", "", 300)]);
        // Two logins here, and a newer export with neither.
        all_rows_are_added(&[one, two], &[login("three", "", "", 500)]);
    }

    #[test]
    fn rows_alike_but_for_their_time_give_one_result() {
        let here = vec![login("p", "", "first", 200), login("p", "", "second", 200)];
        for rows in orders(&[login("p", "", "first", 100), login("p", "", "first", 300)]) {
            let mut data = VaultData { entries: here.clone(), ..Default::default() };
            let before = data.clone();
            assert_eq!(counts(merge(&mut data, rows, 1000)), (0, 0, 1, 1));
            assert!(data == before);
        }
    }

    #[test]
    fn logins_a_fill_made_alike_are_left_alone_by_the_next_import() {
        let here = vec![login("p", "", "", 200), login("p", "s", "", 100)];
        for rows in orders(&[login("q", "s", "", 150), login("p", "s", "", 150)]) {
            let mut data = VaultData { entries: here.clone(), ..Default::default() };
            assert_eq!(counts(merge(&mut data, rows.clone(), 1000)), (0, 1, 1, 1));
            assert_eq!(secrets(&data), [("p", "s", 100), ("p", "s", 1000)]);
            let before = data.clone();
            for again in orders(&rows) {
                assert_eq!(counts(merge(&mut data, again, 2000)), (0, 0, 1, 1));
                assert!(data == before);
            }
        }
    }

    #[test]
    fn an_export_without_times_never_overwrites() {
        let mut data = VaultData::default();
        merge(&mut data, csv("A,u,one,,V,\n"), 100);
        assert_eq!((data.entries[0].created, data.entries[0].modified), (50, 100));
        let before = data.clone();
        assert_eq!(counts(merge(&mut data, csv("A,u,one,,V,\n"), 150)), (0, 0, 1, 0));
        assert!(data == before);
        assert_eq!(counts(merge(&mut data, csv("A,u,changed,,V,\n"), 200)), (0, 0, 0, 1));
        assert!(data == before);
    }

    #[test]
    fn a_login_is_never_stored_without_times() {
        let mut e = login("pw", "", "", 0);
        e.created = 0;
        let mut data = VaultData::default();
        merge(&mut data, vec![e], 70);
        assert_eq!((data.entries[0].created, data.entries[0].modified), (70, 70));
    }

    #[test]
    fn a_login_without_a_source_is_always_added() {
        let mut data = VaultData::default();
        for now in [1, 2] {
            assert_eq!(counts(merge(&mut data, vec![Entry::new("A", now)], now)), (1, 0, 0, 0));
        }
        assert_eq!(data.entries.len(), 2);
    }
}
