//! Changing one login.

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::entry::{DEFAULT_SEQUENCE, Entry, MatchRule, VaultData};
use crate::merge::same_login;

/// The parts of a login you can edit.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Fields {
    pub title: String,
    pub username: String,
    pub email: String,
    pub password: Zeroizing<String>,
    pub urls: Vec<String>,
    pub notes: Zeroizing<String>,
    pub totp: Zeroizing<String>,
    pub group: String,
    pub rules: Vec<MatchRule>,
    pub sequence: Option<String>,
}

impl From<&Entry> for Fields {
    fn from(e: &Entry) -> Self {
        Self {
            title: e.title.clone(),
            username: e.username.clone(),
            email: e.email.clone(),
            password: Zeroizing::new(e.password.clone()),
            urls: e.urls.clone(),
            notes: Zeroizing::new(e.notes.clone()),
            totp: Zeroizing::new(e.totp.clone()),
            group: e.group.clone(),
            rules: e.rules.clone(),
            sequence: e.sequence.clone(),
        }
    }
}

impl Fields {
    /// A login holding exactly these fields, as they are.
    pub fn to_entry(&self, id: Uuid, now: i64) -> Entry {
        let mut e = Entry::new(self.title.clone(), now);
        e.id = id;
        e.username = self.username.clone();
        e.email = self.email.clone();
        e.password = self.password.to_string();
        e.urls = self.urls.clone();
        e.notes = self.notes.to_string();
        e.totp = self.totp.to_string();
        e.group = self.group.clone();
        e.rules = self.rules.clone();
        e.sequence = self.sequence.clone();
        e
    }
}

/// Trim without allocating, so no unwiped copy of a secret is left behind.
fn trim(s: &mut String) {
    s.truncate(s.trim_end().len());
    let start = s.len() - s.trim_start().len();
    s.drain(..start);
}

/// The fields as they're stored. An `Entry`, so the copy is wiped when dropped.
/// Password and notes are never trimmed.
fn tidied(f: &Fields, id: Uuid, now: i64) -> Entry {
    let mut e = f.to_entry(id, now);
    for s in [&mut e.title, &mut e.username, &mut e.email, &mut e.totp, &mut e.group] {
        trim(s);
    }
    if e.title.is_empty() {
        e.title = "(untitled)".into();
    }
    e.urls.iter_mut().for_each(trim);
    e.urls.retain(|u| !u.is_empty());
    e.sequence = e.sequence.take().and_then(|mut s| {
        trim(&mut s);
        (!s.is_empty() && s != DEFAULT_SEQUENCE).then_some(s)
    });
    e
}

pub enum Put {
    Added,
    Updated,
    Unchanged,
}

/// Save an edit of login `id`. With `before` (the fields as they were when editing began) only
/// the fields you changed are written, so a change made elsewhere in the meantime isn't undone.
/// A login that isn't there (never saved, or deleted meanwhile) is added whole.
pub fn put(data: &mut VaultData, id: Uuid, before: Option<&Fields>, after: &Fields, now: i64) -> Put {
    let mut new = tidied(after, id, now);
    let Some(current) = data.entries.iter_mut().find(|e| e.id == id) else {
        // Newer than the deletion, or the next phone sync would delete it again.
        if let Some(gone) = data.deleted.iter().filter(|d| d.id == id).map(|d| d.time).max() {
            new.modified = now.max(gone.saturating_add(1));
            data.deleted.retain(|d| d.id != id);
        }
        data.entries.push(new);
        return Put::Added;
    };
    // Tidied like `after`, so a cosmetic difference isn't an edit.
    let old = before.map(|b| tidied(b, id, now));
    let mut e = current.clone();
    // Swapped, not copied: the replaced secret is wiped along with `new`.
    macro_rules! write_changed {
        ($($field:ident),*) => {$(
            if old.as_ref().is_none_or(|o| o.$field != new.$field) {
                std::mem::swap(&mut e.$field, &mut new.$field);
            }
        )*};
    }
    write_changed!(title, username, email, password, urls, notes, totp, group, rules, sequence);
    if e == *current {
        return Put::Unchanged;
    }
    // Only for what the phone has too. A new link or sequence mustn't count as newer
    // than a password changed on the phone.
    if !same_login(current, &e) {
        e.touch(now);
    }
    *current = e;
    Put::Updated
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{DEFAULT_SEQUENCE, Entry};
    use crate::merge::merge;

    fn one_login() -> (VaultData, Uuid) {
        let mut e = Entry::new("A", 10);
        e.username = "alice".into();
        e.password = "old".into();
        let id = e.id;
        (VaultData { entries: vec![e], ..Default::default() }, id)
    }

    fn rule(exe: &str) -> MatchRule {
        MatchRule { exe: Some(exe.into()), ..Default::default() }
    }

    /// Every field differs from `one_login`'s.
    fn all_new() -> Fields {
        Fields {
            title: "B".into(),
            username: "bob".into(),
            email: "bob@example.com".into(),
            password: "new".to_string().into(),
            urls: vec!["https://example.com".into()],
            notes: "n".to_string().into(),
            totp: "JBSWY3DPEHPK3PXP".to_string().into(),
            group: "g".into(),
            rules: vec![rule("a.exe")],
            sequence: Some("{PASSWORD}".into()),
        }
    }

    #[test]
    fn only_changed_fields_are_written() {
        let (mut d, id) = one_login();
        let before = Fields::from(d.get(id).unwrap());
        d.entries[0].password = "from browser".into(); // changed elsewhere meanwhile
        let after = Fields { notes: "mine".to_string().into(), ..before.clone() };
        assert!(matches!(put(&mut d, id, Some(&before), &after, 50), Put::Updated));
        let e = d.get(id).unwrap();
        assert_eq!((e.password.as_str(), e.notes.as_str()), ("from browser", "mine"));
        assert_eq!(e.modified, 50);
    }

    #[test]
    fn each_field_is_written_on_its_own() {
        // What every field holds after someone else changed them all.
        let elsewhere = Fields {
            title: "C".into(),
            username: "carol".into(),
            email: "carol@example.com".into(),
            password: "other".to_string().into(),
            urls: vec!["https://other.example".into()],
            notes: "theirs".to_string().into(),
            totp: "KRSXG5CTMVRXEZLU".to_string().into(),
            group: "h".into(),
            rules: vec![rule("c.exe")],
            sequence: Some("{USERNAME}".into()),
        };
        macro_rules! one_at_a_time {
            ($($field:ident),*) => {$({
                let (mut d, id) = one_login();
                let before = Fields::from(d.get(id).unwrap());
                put(&mut d, id, None, &elsewhere, 20);
                let after = Fields { $field: all_new().$field, ..before.clone() };
                assert!(matches!(put(&mut d, id, Some(&before), &after, 50), Put::Updated), stringify!($field));
                let want = Fields { $field: all_new().$field, ..elsewhere.clone() };
                assert!(Fields::from(d.get(id).unwrap()) == want, stringify!($field));
            })*};
        }
        one_at_a_time!(title, username, email, password, urls, notes, totp, group, rules, sequence);
    }

    /// The phone changes the password at 100; then the PC saves `after` through `put` at 200 and they merge.
    fn pc_only_edit_after_a_phone_edit(change: fn(&mut Fields)) {
        for last_sync in [Some(50), None] {
            let (mut pc, id) = one_login();
            let mut phone = pc.clone();
            phone.entries[0].password = "from phone".into();
            phone.entries[0].touch(100);
            let before = Fields::from(pc.get(id).unwrap());
            let mut after = before.clone();
            change(&mut after);
            assert!(matches!(put(&mut pc, id, Some(&before), &after, 200), Put::Updated));
            assert_eq!(pc.get(id).unwrap().modified, 10);
            let report = merge(&mut pc, &phone, last_sync, 300);
            assert_eq!((pc.entries.len(), report.conflicts), (1, 0), "{last_sync:?}");
            let e = pc.get(id).unwrap();
            assert_eq!(e.password, "from phone", "{last_sync:?}");
            assert_eq!((&e.rules, &e.sequence), (&after.rules, &after.sequence), "{last_sync:?}");
        }
    }

    #[test]
    fn linking_a_program_is_not_a_login_edit() {
        pc_only_edit_after_a_phone_edit(|f| f.rules.push(rule("a.exe")));
    }

    #[test]
    fn setting_a_sequence_is_not_a_login_edit() {
        pc_only_edit_after_a_phone_edit(|f| f.sequence = Some("{PASSWORD}".into()));
    }

    #[test]
    fn without_a_before_every_field_is_written() {
        let (mut d, id) = one_login();
        assert!(matches!(put(&mut d, id, None, &all_new(), 50), Put::Updated));
        assert!(Fields::from(d.get(id).unwrap()) == all_new());
    }

    #[test]
    fn what_fields_does_not_cover_stays() {
        let (mut d, id) = one_login();
        d.entries[0].source = Some("protonpass:1:2".into());
        d.entries[0].extra.insert("colour".into(), "red".into());
        put(&mut d, id, None, &all_new(), 50);
        let e = d.get(id).unwrap();
        assert_eq!((e.created, e.source.as_deref()), (10, Some("protonpass:1:2")));
        assert_eq!(e.extra["colour"], "red");
    }

    #[test]
    fn saving_without_changes_changes_nothing() {
        let (mut d, id) = one_login();
        let before = Fields::from(d.get(id).unwrap());
        let was = d.clone();
        assert!(matches!(put(&mut d, id, Some(&before), &before, 50), Put::Unchanged));
        assert!(matches!(put(&mut d, id, None, &before, 50), Put::Unchanged));
        // The same change was already made elsewhere.
        d.entries[0].password = "new".into();
        let after = Fields { password: "new".to_string().into(), ..before.clone() };
        assert!(matches!(put(&mut d, id, Some(&before), &after, 50), Put::Unchanged));
        assert_eq!(d.get(id).unwrap().modified, 10);
        d.entries[0].password = "old".into();
        assert!(d == was);
    }

    #[test]
    fn a_cosmetic_difference_is_not_an_edit() {
        let (mut d, id) = one_login();
        d.entries[0].username = " spaced ".into(); // as an import may leave it
        let before = Fields::from(d.get(id).unwrap());
        let after = Fields {
            title: " A ".into(),
            username: "spaced".into(),
            urls: vec!["  ".into()],
            sequence: Some(format!(" {DEFAULT_SEQUENCE} ")),
            ..before.clone()
        };
        assert!(matches!(put(&mut d, id, Some(&before), &after, 50), Put::Unchanged));
        let e = d.get(id).unwrap();
        assert_eq!((e.username.as_str(), e.modified), (" spaced ", 10));
    }

    #[test]
    fn passwords_keep_their_spaces() {
        let (mut d, id) = one_login();
        let before = Fields::from(d.get(id).unwrap());
        let after = Fields {
            title: " A ".into(),
            password: " pw ".to_string().into(),
            notes: " note\n".to_string().into(),
            ..before.clone()
        };
        put(&mut d, id, Some(&before), &after, 50);
        let e = d.get(id).unwrap();
        assert_eq!((e.title.as_str(), e.password.as_str(), e.notes.as_str()), ("A", " pw ", " note\n"));
    }

    #[test]
    fn everything_else_is_tidied() {
        let mut d = VaultData::default();
        let id = Uuid::new_v4();
        let after = Fields {
            title: "   ".into(),
            username: " u ".into(),
            email: " e@x ".into(),
            group: " g ".into(),
            totp: " JBSWY3DPEHPK3PXP\n".to_string().into(),
            urls: vec![" a.com ".into(), "".into(), "  ".into(), "b.com".into()],
            sequence: Some("  ".into()),
            ..Default::default()
        };
        put(&mut d, id, None, &after, 50);
        let e = d.get(id).unwrap();
        assert_eq!((e.title.as_str(), e.username.as_str(), e.email.as_str()), ("(untitled)", "u", "e@x"));
        assert_eq!((e.group.as_str(), e.totp.as_str(), &e.sequence), ("g", "JBSWY3DPEHPK3PXP", &None));
        assert_eq!(e.urls, ["a.com", "b.com"]);
        for (typed, stored) in [(DEFAULT_SEQUENCE, None), (" {PASSWORD} ", Some("{PASSWORD}"))] {
            let after = Fields { sequence: Some(typed.into()), ..after.clone() };
            put(&mut d, id, None, &after, 60);
            assert_eq!(d.get(id).unwrap().sequence.as_deref(), stored);
        }
    }

    #[test]
    fn a_new_login_is_added() {
        let mut d = VaultData::default();
        let id = Uuid::new_v4();
        assert!(matches!(put(&mut d, id, None, &all_new(), 50), Put::Added));
        let e = d.get(id).unwrap();
        assert_eq!((e.created, e.modified, d.entries.len()), (50, 50, 1));
        assert!(Fields::from(e) == all_new());
    }

    #[test]
    fn editing_a_deleted_login_brings_it_back() {
        let (mut d, id) = one_login();
        let before = Fields::from(d.get(id).unwrap());
        d.remove(id, 100);
        d.remove(id, 100);
        let after = Fields { notes: "mine".to_string().into(), ..before.clone() };
        assert!(matches!(put(&mut d, id, Some(&before), &after, 200), Put::Added));
        // Whole, not just the changed field.
        assert!(Fields::from(d.get(id).unwrap()) == after);
        assert!(d.deleted.is_empty());
        assert_eq!(d.get(id).unwrap().modified, 200);
    }

    #[test]
    fn a_login_brought_back_survives_the_next_merge() {
        let (mut d, id) = one_login();
        let before = Fields::from(d.get(id).unwrap());
        d.remove(id, 100);
        let phone = d.clone(); // the phone has heard of the deletion
        put(&mut d, id, Some(&before), &before, 50); // and the clock went back
        assert_eq!(d.get(id).unwrap().modified, 101);
        merge(&mut d, &phone, Some(100), 60);
        assert!(d.get(id).is_some() && d.deleted.is_empty());
    }

    #[test]
    fn an_edit_moves_forward_when_the_clock_goes_back() {
        let (mut d, id) = one_login();
        put(&mut d, id, None, &all_new(), 3);
        assert_eq!(d.get(id).unwrap().modified, 11);
    }

    #[test]
    fn to_entry_copies_the_fields_as_they_are() {
        let f = Fields { username: " u ".into(), ..all_new() };
        let id = Uuid::new_v4();
        let e = f.to_entry(id, 7);
        assert_eq!((e.id, e.created, e.modified), (id, 7, 7));
        assert!(Fields::from(&e) == f);
        assert!(serde_json::from_str::<Fields>(&serde_json::to_string(&f).unwrap()).unwrap() == f);
    }
}
