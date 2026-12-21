pub mod protonpass;

use crate::entry::Entry;
use crate::vault::VaultData;

#[derive(Debug, Default)]
pub struct MergeStats {
    pub added: usize,
    pub updated: usize,
}

/// Merge imported entries into the vault. Entries with the same `source`
/// are updated in place (keeping your match rules and auto-type sequence),
/// so re-importing a newer export does not create duplicates.
pub fn merge(data: &mut VaultData, incoming: Vec<Entry>) -> MergeStats {
    let mut stats = MergeStats::default();
    for new in incoming {
        let existing = new
            .source
            .as_ref()
            .and_then(|src| data.entries.iter_mut().find(|e| e.source.as_ref() == Some(src)));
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
                    e.touch();
                }
                stats.updated += 1;
            }
            None => {
                data.entries.push(new);
                stats.added += 1;
            }
        }
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::MatchRule;

    #[test]
    fn reimport_updates_and_keeps_rules() {
        let mut data = VaultData::default();
        let r = protonpass::parse_json(protonpass::SAMPLE_JSON.as_bytes(), false).unwrap();
        let s = merge(&mut data, r.entries);
        assert_eq!((s.added, s.updated), (2, 0));
        data.entries[0].rules.push(MatchRule { exe: Some("Discord.exe".into()), title: None });

        let r = protonpass::parse_json(protonpass::SAMPLE_JSON.as_bytes(), false).unwrap();
        let s = merge(&mut data, r.entries);
        assert_eq!((s.added, s.updated), (0, 2));
        assert_eq!(data.entries.len(), 2);
        assert_eq!(data.entries[0].rules.len(), 1);
    }
}
