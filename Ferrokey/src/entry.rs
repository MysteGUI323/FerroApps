use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroize;

/// Default auto-type sequence, same idea as KeePass.
pub const DEFAULT_SEQUENCE: &str = "{USERNAME}{TAB}{PASSWORD}{ENTER}";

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
}

impl std::fmt::Display for MatchRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
}

impl Entry {
    pub fn new(title: impl Into<String>) -> Self {
        let now = now_secs();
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
        }
    }

    /// Call after every edit. Phone sync keeps the newest version, so this must
    /// always move forward, even if the clock was set back.
    pub fn touch(&mut self) {
        self.modified = now_secs().max(self.modified + 1);
    }

    pub fn short_id(&self) -> String {
        self.id.simple().to_string()[..8].to_string()
    }

    /// Username to type: falls back to the email when no username is stored
    /// (common for Proton Pass logins that only have an email).
    pub fn login_name(&self) -> &str {
        if self.username.is_empty() { &self.email } else { &self.username }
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

pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
