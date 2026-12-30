//! Bringing logins in from elsewhere.

pub mod protonpass;

pub use protonpass::{ImportError, ImportReport};

use crate::entry::{Entry, VaultData};

#[derive(Debug, Default)]
pub struct MergeStats {
    pub added: usize,
    pub updated: usize,
}

/// Merge imported entries into the vault. Entries with the same `source`
/// are updated in place (keeping your match rules and auto-type sequence),
/// so re-importing a newer export does not create duplicates.
pub fn merge(d: &mut VaultData, incoming: Vec<Entry>, now: i64) -> MergeStats {
    let mut stats = MergeStats::default();
    for new in incoming {
        let existing =
            new.source.as_ref().and_then(|src| d.entries.iter_mut().find(|e| e.source.as_ref() == Some(src)));
        match existing {
            Some(e) => {
                let before = e.clone();
                e.title = new.title.clone();
                e.username = new.username.clone();
                e.email = new.email.clone();
                e.password = new.password.clone();
                e.urls = new.urls.clone();
                e.notes = new.notes.clone();
                e.totp = new.totp.clone();
                e.group = new.group.clone();
                // Counts as an edit made now, so phone sync doesn't undo it.
                if *e != before {
                    e.touch(now);
                }
                stats.updated += 1;
            }
            None => {
                d.entries.push(new);
                stats.added += 1;
            }
        }
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{MatchRule, VaultData};

    fn sample(now: i64) -> Vec<crate::entry::Entry> {
        protonpass::parse("data.json", protonpass::SAMPLE_JSON.as_bytes(), false, now).unwrap().entries
    }

    #[test]
    fn reimport_updates_and_keeps_rules() {
        let mut data = VaultData::default();
        let s = merge(&mut data, sample(10), 10);
        assert_eq!((s.added, s.updated), (2, 0));
        data.entries[0].rules.push(MatchRule { exe: Some("Discord.exe".into()), ..Default::default() });
        data.entries[0].sequence = Some("{PASSWORD}".into());
        let before = data.clone();

        // Nothing differs: counted as updated, as before, but not touched.
        let s = merge(&mut data, sample(20), 20);
        assert_eq!((s.added, s.updated), (0, 2));
        assert!(data == before);
    }

    #[test]
    fn reimport_of_a_changed_login_takes_the_new_values_and_moves_modified() {
        let mut data = VaultData::default();
        merge(&mut data, sample(10), 10);
        let id = data.entries[0].id;
        data.entries[0].rules.push(MatchRule { exe: Some("Discord.exe".into()), ..Default::default() });
        data.entries[0].sequence = Some("{PASSWORD}".into());
        data.entries[0].password = "edited here".into();

        // The export is older than the vault's copy, and the clock is behind it.
        data.entries[0].modified = 2_000_000_000;
        merge(&mut data, sample(20), 20);
        let e = &data.entries[0];
        assert_eq!((e.id, e.password.as_str(), e.modified), (id, "p@ss,\"word", 2_000_000_001));
        assert_eq!((e.rules.len(), e.sequence.as_deref()), (1, Some("{PASSWORD}")));
        assert_eq!(data.entries[1].modified, 10);
    }

    #[test]
    fn a_login_without_a_source_is_always_added() {
        let mut data = VaultData::default();
        for now in [1, 2] {
            let s = merge(&mut data, vec![crate::entry::Entry::new("A", now)], now);
            assert_eq!((s.added, s.updated), (1, 0));
        }
        assert_eq!(data.entries.len(), 2);
    }
}
