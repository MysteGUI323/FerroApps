//! A saved login and the vault's contents.

use std::fmt;
use std::ops::{Deref, DerefMut};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

/// Default auto-type sequence, same idea as KeePass.
pub const DEFAULT_SEQUENCE: &str = "{USERNAME}{TAB}{PASSWORD}{ENTER}";

/// Fields a newer version wrote; kept so saving here doesn't lose them.
/// They may be secrets, so they're wiped on drop and never printed.
///
/// A type of its own so the structs holding it need no `Drop`, which would rule out `..Default::default()`.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Extra(Map<String, Value>);

impl Deref for Extra {
    type Target = Map<String, Value>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Extra {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl fmt::Debug for Extra {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("..")
    }
}

impl Drop for Extra {
    fn drop(&mut self) {
        self.0.values_mut().for_each(wipe);
    }
}

/// Wipe every string inside a JSON value.
pub(crate) fn wipe(v: &mut Value) {
    match v {
        Value::String(s) => s.zeroize(),
        Value::Array(a) => a.iter_mut().for_each(wipe),
        Value::Object(o) => o.values_mut().for_each(wipe),
        _ => {}
    }
}

/// A rule that ties an entry to a program/window.
/// Every field that is set must match. An entry matches if ANY of its rules match.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MatchRule {
    /// Executable file name (e.g. "Discord.exe") or a full path. Case-insensitive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe: Option<String>,
    /// Window title filter. Plain text = "title contains" (case-insensitive).
    /// Prefix with "re:" for a regex, e.g. "re:^Steam Login$".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl fmt::Display for MatchRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = Vec::new();
        if let Some(e) = &self.exe {
            parts.push(format!("exe = {e}"));
        }
        if let Some(t) = &self.title {
            parts.push(format!("title ~ {t}"));
        }
        write!(f, "{}", parts.join(" AND "))
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: Uuid,
    pub title: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub urls: Vec<String>,
    #[serde(default)]
    pub notes: String,
    /// otpauth:// URI or a bare base32 secret.
    #[serde(default)]
    pub totp: String,
    /// Folder / Proton Pass vault name.
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub rules: Vec<MatchRule>,
    /// Custom auto-type sequence. None = DEFAULT_SEQUENCE.
    #[serde(default)]
    pub sequence: Option<String>,
    /// Stable id from the import source, used to update instead of duplicate on re-import.
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub modified: i64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Only what's safe in a log: everything else may be secret.
impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry").field("id", &self.id).field("title", &self.title).finish_non_exhaustive()
    }
}

impl Entry {
    pub fn new(title: impl Into<String>, now: i64) -> Self {
        Self {
            id: Uuid::new_v4(),
            title: title.into(),
            username: String::new(),
            email: String::new(),
            password: String::new(),
            urls: Vec::new(),
            notes: String::new(),
            totp: String::new(),
            group: String::new(),
            rules: Vec::new(),
            sequence: None,
            source: None,
            created: now,
            modified: now,
            extra: Extra::default(),
        }
    }

    /// Call after every edit. Phone sync keeps the newest version, so this must
    /// always move forward, even if the clock was set back.
    pub fn touch(&mut self, now: i64) {
        self.modified = now.max(self.modified.saturating_add(1));
    }

    /// Username to type: falls back to the email when no username is stored
    /// (common for Proton Pass logins that only have an email).
    pub fn login_name(&self) -> &str {
        if self.username.is_empty() { &self.email } else { &self.username }
    }

    /// Same login details? Ignores times and the fields that phones and exports don't have.
    pub(crate) fn same_contents(&self, other: &Entry) -> bool {
        self.title == other.title
            && self.username == other.username
            && self.email == other.email
            && self.password == other.password
            && self.urls == other.urls
            && self.notes == other.notes
            && self.totp == other.totp
            && self.group == other.group
    }

    pub fn sequence(&self) -> &str {
        self.sequence.as_deref().unwrap_or(DEFAULT_SEQUENCE)
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.password.zeroize();
        self.totp.zeroize();
        self.notes.zeroize();
        self.username.zeroize();
        self.email.zeroize();
    }
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VaultData {
    pub entries: Vec<Entry>,
    /// Deleted logins, so phone sync deletes them on the other side instead of bringing them back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted: Vec<Deleted>,
    /// Keys of earlier master passwords (hex), newest last. Lets phone sync still read a
    /// phone copy saved before the password change. Only readable with the current password.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) old_keys: Vec<Zeroizing<String>>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Leaves out `old_keys` and `extra`, which may hold secrets.
impl fmt::Debug for VaultData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VaultData")
            .field("entries", &self.entries)
            .field("deleted", &self.deleted)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Deleted {
    pub id: Uuid,
    pub time: i64,
    #[serde(flatten)]
    pub extra: Extra,
}

impl VaultData {
    /// Delete a login. Always use this, not `entries.remove`, so the phone hears about it.
    /// False = there's no such login.
    pub fn remove(&mut self, id: Uuid, now: i64) -> bool {
        let Some(i) = self.entries.iter().position(|e| e.id == id) else { return false };
        let time = now.max(self.entries[i].modified);
        self.entries.remove(i);
        self.deleted.push(Deleted { id, time, ..Default::default() });
        true
    }

    pub fn get(&self, id: Uuid) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Same logins and deletions, in any order.
    pub fn same_contents(&self, o: &Self) -> bool {
        self.entries.len() == o.entries.len()
            && self.deleted.len() == o.deleted.len()
            && self.entries.iter().all(|e| o.entries.iter().any(|x| x.id == e.id && x == e))
            && self.deleted.iter().all(|d| o.deleted.contains(d))
            && self.old_keys == o.old_keys
            && self.extra == o.extra
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use uuid::Uuid;

    #[test]
    fn unknown_fields_survive() {
        let json =
            r#"{"entries":[{"id":"11111111-2222-4333-8444-555555555555","title":"A","colour":"red"}],"theme":7}"#;
        let d: VaultData = serde_json::from_str(json).unwrap();
        let back: Value = serde_json::to_value(&d).unwrap();
        assert_eq!(back["entries"][0]["colour"], "red");
        assert_eq!(back["theme"], 7);
    }

    #[test]
    fn json_keeps_the_old_names_and_omits_empty_lists() {
        let back = serde_json::to_string(&VaultData::default()).unwrap();
        assert_eq!(back, r#"{"entries":[]}"#);
        let json =
            r#"{"entries":[],"deleted":[{"id":"11111111-2222-4333-8444-555555555555","time":5}],"old_keys":["ab"]}"#;
        let d: VaultData = serde_json::from_str(json).unwrap();
        assert!(d.extra.is_empty());
        assert_eq!(serde_json::to_string(&d).unwrap(), json);
        // Same field order as the old Entry.
        let mut e = Entry::new("A", 3);
        e.id = Uuid::nil();
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"id":"00000000-0000-0000-0000-000000000000","title":"A","username":"","email":"","password":"","urls":[],"notes":"","totp":"","group":"","rules":[],"sequence":null,"source":null,"created":3,"modified":3}"#
        );
    }

    #[test]
    fn touch_moves_forward_when_the_clock_goes_back() {
        let mut e = Entry::new("A", 1000);
        e.touch(500);
        assert_eq!(e.modified, 1001);
        e.touch(2000);
        assert_eq!((e.created, e.modified), (1000, 2000));
    }

    #[test]
    fn login_name_and_sequence_fall_back() {
        let mut e = Entry::new("A", 0);
        e.email = "me@proton.me".into();
        assert_eq!(e.login_name(), "me@proton.me");
        e.username = "me".into();
        assert_eq!(e.login_name(), "me");
        assert_eq!(e.sequence(), DEFAULT_SEQUENCE);
        e.sequence = Some("{PASSWORD}".into());
        assert_eq!(e.sequence(), "{PASSWORD}");
    }

    #[test]
    fn match_rule_display() {
        let r = MatchRule { exe: Some("a.exe".into()), title: Some("Login".into()), ..Default::default() };
        assert_eq!(r.to_string(), "exe = a.exe AND title ~ Login");
        assert_eq!(MatchRule::default().to_string(), "");
    }

    #[test]
    fn debug_hides_secrets() {
        let mut e = Entry::new("A", 0);
        e.password = "s3cret".into();
        e.totp = "JBSWY3DPEHPK3PXP".into();
        e.notes = "pin 1234".into();
        e.extra.insert("recovery".into(), "zebra".into());
        let s = format!("{e:?}");
        assert!(!s.contains("s3cret") && !s.contains("JBSW") && !s.contains("1234") && !s.contains("zebra"));
        assert!(s.contains("\"A\"") && s.contains(&e.id.to_string()));
        let mut d = VaultData { entries: vec![e], ..Default::default() };
        d.old_keys.push(zeroize::Zeroizing::new("deadbeef".into()));
        d.extra.insert("backup".into(), "giraffe".into());
        let s = format!("{d:?}");
        assert!(!s.contains("s3cret") && !s.contains("deadbeef") && !s.contains("zebra") && !s.contains("giraffe"));
    }

    #[test]
    fn remove_leaves_a_deletion_record() {
        let mut d = VaultData { entries: vec![Entry::new("A", 100), Entry::new("B", 100)], ..Default::default() };
        let (a, b) = (d.entries[0].id, d.entries[1].id);
        assert_eq!(d.get(a).unwrap().title, "A");
        assert!(d.remove(a, 200));
        assert!(d.get(a).is_none() && !d.remove(a, 200));
        // A clock set back must not make the deletion older than the last edit.
        assert!(d.remove(b, 50));
        assert_eq!(
            d.deleted,
            vec![
                Deleted { id: a, time: 200, ..Default::default() },
                Deleted { id: b, time: 100, ..Default::default() }
            ]
        );
    }

    #[test]
    fn same_contents_ignores_order() {
        let mut a = VaultData { entries: vec![Entry::new("A", 1), Entry::new("B", 1)], ..Default::default() };
        a.deleted = vec![
            Deleted { id: Uuid::new_v4(), time: 1, ..Default::default() },
            Deleted { id: Uuid::new_v4(), time: 2, ..Default::default() },
        ];
        let mut b = a.clone();
        b.entries.reverse();
        b.deleted.reverse();
        assert!(a.same_contents(&b));
        b.entries[0].password = "new".into();
        assert!(!a.same_contents(&b));
        let mut c = a.clone();
        c.old_keys.push(zeroize::Zeroizing::new("ab".into()));
        assert!(!a.same_contents(&c));
        let mut c = a.clone();
        c.extra.insert("theme".into(), 7.into());
        assert!(!a.same_contents(&c));
    }

    #[test]
    fn unknown_fields_in_rules_and_deletions_survive() {
        let json = r#"{"entries":[{"id":"11111111-2222-4333-8444-555555555555","title":"A","username":"","email":"","password":"","urls":[],"notes":"","totp":"","group":"","rules":[{"exe":"a.exe","class":"zebra"}],"sequence":null,"source":null,"created":0,"modified":0}],"deleted":[{"id":"11111111-2222-4333-8444-555555555555","time":5,"why":"giraffe"}]}"#;
        let d: VaultData = serde_json::from_str(json).unwrap();
        assert_eq!(serde_json::to_string(&d).unwrap(), json);
        let s = format!("{d:?} {:?} {:?}", d.entries[0].rules, d.deleted);
        assert!(!s.contains("zebra") && !s.contains("giraffe"), "{s}");
        // A rule with something extra is not the same rule without it.
        let plain = MatchRule { exe: Some("a.exe".into()), ..Default::default() };
        assert_ne!(d.entries[0].rules[0], plain);
        assert_eq!(serde_json::to_string(&plain).unwrap(), r#"{"exe":"a.exe"}"#);
        let gone = Deleted { time: 5, ..Default::default() };
        assert_eq!(serde_json::to_string(&gone).unwrap(), r#"{"id":"00000000-0000-0000-0000-000000000000","time":5}"#);
    }

    #[test]
    fn wiping_reaches_nested_strings() {
        let mut v = serde_json::json!({"a": "x", "b": ["y", {"c": "z"}], "n": 1});
        wipe(&mut v);
        assert_eq!(v, serde_json::json!({"a": "", "b": ["", {"c": ""}], "n": 1}));
    }
}
