//! Bringing logins in from elsewhere.

pub mod protonpass;

pub use protonpass::{ImportError, ImportReport};

use crate::entry::{Entry, VaultData};

#[derive(Debug, Default)]
pub struct MergeStats {
    pub added: usize,
    pub updated: usize,
    /// Already the same as the export.
    pub unchanged: usize,
    /// Differs from the export and was left as it is here.
    pub kept: usize,
}

/// Merge imported entries into the vault, so that no password or 2FA secret is lost unnoticed.
///
/// Entries with the same `source` are the same login, and each is matched by one incoming entry
/// at most, so two CSV rows that look alike both stay. A match only takes the export's values if
/// the export is newer, except that an empty password or 2FA secret is always filled. Match rules and auto-type sequence are always yours.
pub fn merge(d: &mut VaultData, incoming: Vec<Entry>, now: i64) -> MergeStats {
    // Closest matches first, over all rows, so the order of the rows doesn't decide who gets what.
    let passes: [fn(&Entry, &Entry) -> bool; 3] = [same_contents, |a, b| a.password == b.password, |_, _| true];
    let mut claimed = vec![false; d.entries.len()];
    let mut matches = vec![None; incoming.len()];
    for alike in passes {
        for (new, found) in incoming.iter().zip(&mut matches) {
            if found.is_some() || new.source.is_none() {
                continue;
            }
            *found = (0..claimed.len()).find(|&i| {
                let e = &d.entries[i];
                !claimed[i] && e.source == new.source && alike(e, new)
            });
            if let Some(i) = *found {
                claimed[i] = true;
            }
        }
    }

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
        if same_contents(e, &new) {
            stats.unchanged += 1;
            continue;
        }
        let changed = if new.modified > e.modified { take(e, new) } else { fill(e, new) };
        if changed {
            // Counts as an edit made now, so phone sync doesn't undo it.
            e.touch(now);
            stats.updated += 1;
        } else {
            stats.kept += 1;
        }
    }
    stats
}

/// Whether what an export carries is the same in both.
fn same_contents(a: &Entry, b: &Entry) -> bool {
    a.title == b.title
        && a.username == b.username
        && a.email == b.email
        && a.password == b.password
        && a.urls == b.urls
        && a.notes == b.notes
        && a.totp == b.totp
        && a.group == b.group
}

/// Fill an empty password or 2FA secret, which loses nothing. True if `e` changed.
fn fill(e: &mut Entry, mut new: Entry) -> bool {
    let mut changed = false;
    for (here, there) in [(&mut e.password, &mut new.password), (&mut e.totp, &mut new.totp)] {
        if here.is_empty() && !there.is_empty() {
            std::mem::swap(here, there);
            changed = true;
        }
    }
    changed
}

/// Take the values of `new`, except that an empty secret never replaces one. True if `e` changed.
fn take(e: &mut Entry, mut new: Entry) -> bool {
    let mut changed = false;
    // Swapped, not copied: the replaced secret is wiped along with `new`.
    macro_rules! swap_if {
        ($wanted:expr, $($field:ident),*) => {$(
            let wanted: fn(&Entry) -> bool = $wanted;
            if e.$field != new.$field && wanted(&new) {
                std::mem::swap(&mut e.$field, &mut new.$field);
                changed = true;
            }
        )*};
    }
    swap_if!(|_| true, title, username, email, urls, group);
    swap_if!(|n| !n.password.is_empty(), password);
    swap_if!(|n| !n.totp.is_empty(), totp);
    swap_if!(|n| !n.notes.is_empty(), notes);
    changed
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

        // Only empty values differ: nothing to take, and you're told it was kept.
        let before = data.clone();
        for modified in [200, 900] {
            assert_eq!(counts(merge(&mut data, vec![login("", "", "", modified)], 950)), (0, 0, 0, 1));
            assert!(data == before);
        }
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

        assert_eq!(counts(merge(&mut data, export(), 200)), (0, 1, 0, 0));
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
            assert_eq!(counts(s), (0, 1, 0, 0));
            let e = &data.entries[0];
            assert_eq!((e.password.as_str(), e.totp.as_str(), e.notes.as_str()), ("pw", "seed", ""));
            assert_eq!((e.username.as_str(), e.modified), ("mine", 200));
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
