//! Proton Pass import.
//!
//! Supports the formats Proton Pass exports without a password:
//!   * the unencrypted export ZIP (contains `Proton Pass/data.json`)
//!   * that `data.json` on its own (also what you get after decrypting a PGP export)
//!   * the CSV export
//!
//! The PGP-encrypted export is detected and rejected with instructions,
//! since decrypting it needs your PGP passphrase (Gpg4win on Windows).

use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::entry::Entry;

#[derive(Debug, Default)]
pub struct ImportReport {
    pub entries: Vec<Entry>,
    pub skipped_trashed: usize,
    /// Non-login items (notes, aliases, cards, identities...) by type.
    pub skipped_other: Vec<(String, usize)>,
}

impl ImportReport {
    fn skip_type(&mut self, t: &str) {
        match self.skipped_other.iter_mut().find(|(k, _)| k == t) {
            Some((_, n)) => *n += 1,
            None => self.skipped_other.push((t.to_string(), 1)),
        }
    }
}

const PGP_HELP: &str = "This is a PGP-encrypted Proton Pass export. Either:\n  \
  1. Export again from Proton Pass (Settings > Export) and pick the unencrypted ZIP or CSV, or\n  \
  2. Decrypt it first: install Gpg4win, right-click data.pgp > Decrypt, then import the resulting .json.\n\
Delete the decrypted file once the import is done.";

pub fn import_file(path: &Path, include_trash: bool) -> Result<ImportReport> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    match ext.as_str() {
        "zip" => import_zip(path, include_trash),
        "csv" => {
            let f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
            parse_csv(f)
        }
        "pgp" | "gpg" | "asc" => bail!(PGP_HELP),
        _ => {
            let mut buf = Zeroizing::new(Vec::new());
            File::open(path)
                .with_context(|| format!("opening {}", path.display()))?
                .read_to_end(&mut buf)?;
            if buf.starts_with(b"-----BEGIN PGP") {
                bail!(PGP_HELP);
            }
            parse_json(&buf, include_trash)
        }
    }
}

fn import_zip(path: &Path, include_trash: bool) -> Result<ImportReport> {
    let f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut zip = zip::ZipArchive::new(f).context("not a valid ZIP file")?;
    let names: Vec<String> = (0..zip.len())
        .filter_map(|i| zip.by_index(i).ok().and_then(|f| f.name().ok().map(|n| n.to_string())))
        .collect();

    if let Some(name) = names.iter().find(|n| n.to_lowercase().ends_with(".json")) {
        let mut buf = Zeroizing::new(Vec::new());
        zip.by_name(name)?.read_to_end(&mut buf)?;
        return parse_json(&buf, include_trash);
    }
    if let Some(name) = names.iter().find(|n| n.to_lowercase().ends_with(".csv")) {
        let mut buf = Zeroizing::new(Vec::new());
        zip.by_name(name)?.read_to_end(&mut buf)?;
        return parse_csv(&buf[..]);
    }
    if names.iter().any(|n| n.to_lowercase().ends_with(".pgp")) {
        bail!(PGP_HELP);
    }
    bail!("no data.json or CSV found in the ZIP (files: {})", names.join(", "))
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn parse_json(bytes: &[u8], include_trash: bool) -> Result<ImportReport> {
    let root: Value = serde_json::from_slice(bytes).context("not valid Proton Pass JSON")?;
    if root.get("encrypted").and_then(Value::as_bool) == Some(true) {
        bail!(PGP_HELP);
    }
    let vaults = root
        .get("vaults")
        .and_then(Value::as_object)
        .context("JSON has no 'vaults' object; is this a Proton Pass export?")?;

    let mut rep = ImportReport::default();
    for (share_id, vault) in vaults {
        let vault_name = s(vault, "name");
        let Some(items) = vault.get("items").and_then(Value::as_array) else { continue };
        for item in items {
            // state: 1 = active, 2 = trashed
            if item.get("state").and_then(Value::as_i64) == Some(2) && !include_trash {
                rep.skipped_trashed += 1;
                continue;
            }
            let data = &item["data"];
            let kind = s(data, "type");
            if kind != "login" {
                rep.skip_type(if kind.is_empty() { "unknown" } else { kind });
                continue;
            }
            let meta = &data["metadata"];
            let content = &data["content"];

            let mut e = Entry::new(s(meta, "name"));
            e.group = vault_name.to_string();
            e.notes = s(meta, "note").to_string();
            // Newer exports split username/email; older ones only have "username".
            e.username = first_nonempty(&[s(content, "itemUsername"), s(content, "username")]);
            e.email = s(content, "itemEmail").to_string();
            e.password = s(content, "password").to_string();
            e.totp = s(content, "totpUri").to_string();
            e.urls = content
                .get("urls")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|u| u.as_str().map(String::from)).collect())
                .unwrap_or_default();

            // Custom fields (text / hidden / totp) go into the notes so nothing is lost.
            if let Some(extra) = data.get("extraFields").and_then(Value::as_array) {
                for f in extra {
                    let name = s(f, "fieldName");
                    let val = f.get("data").map(|d| s(d, "content")).unwrap_or("");
                    if s(f, "type") == "totp" && e.totp.is_empty() {
                        e.totp = val.to_string();
                    } else if !val.is_empty() {
                        if !e.notes.is_empty() {
                            e.notes.push('\n');
                        }
                        e.notes.push_str(&format!("{name}: {val}"));
                    }
                }
            }
            if e.title.is_empty() {
                e.title = e.urls.first().cloned().unwrap_or_else(|| "(untitled)".into());
            }
            if let Some(t) = item.get("createTime").and_then(Value::as_i64) {
                e.created = t;
            }
            if let Some(t) = item.get("modifyTime").and_then(Value::as_i64) {
                e.modified = t;
            }
            e.source = Some(format!("protonpass:{share_id}:{}", s(item, "itemId")));
            rep.entries.push(e);
        }
    }
    Ok(rep)
}

fn first_nonempty(opts: &[&str]) -> String {
    opts.iter().find(|x| !x.is_empty()).copied().unwrap_or("").to_string()
}

/// CSV export. Columns are matched by header name, so column order does not matter.
/// Known Proton headers: type,name,url,email,username,password,note,totp,createTime,modifyTime,vault
pub fn parse_csv<R: Read>(reader: R) -> Result<ImportReport> {
    let mut rdr = csv::ReaderBuilder::new().flexible(true).from_reader(reader);
    let headers: Vec<String> = rdr.headers()?.iter().map(|h| h.trim().to_lowercase()).collect();
    let col = |names: &[&str]| names.iter().find_map(|n| headers.iter().position(|h| h == n));
    let c_type = col(&["type"]);
    let c_name = col(&["name", "title"]);
    let c_url = col(&["url", "urls", "website"]);
    let c_email = col(&["email"]);
    let c_user = col(&["username", "login"]);
    let c_pass = col(&["password"]);
    let c_note = col(&["note", "notes"]);
    let c_totp = col(&["totp", "otp", "totpuri"]);
    let c_vault = col(&["vault", "folder"]);
    let c_ctime = col(&["createtime"]);
    let c_mtime = col(&["modifytime"]);
    if c_pass.is_none() {
        bail!("CSV has no 'password' column; is this a Proton Pass CSV export?");
    }

    let mut rep = ImportReport::default();
    for rec in rdr.records() {
        let rec = rec?;
        let get = |c: Option<usize>| c.and_then(|i| rec.get(i)).unwrap_or("").to_string();
        let kind = get(c_type);
        if !kind.is_empty() && !kind.eq_ignore_ascii_case("login") {
            rep.skip_type(&kind);
            continue;
        }
        let mut e = Entry::new(get(c_name));
        e.username = get(c_user);
        e.email = get(c_email);
        e.password = get(c_pass);
        e.notes = get(c_note);
        e.totp = get(c_totp);
        e.group = get(c_vault);
        e.urls = get(c_url)
            .split([',', ' ', '\n'])
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(String::from)
            .collect();
        if e.title.is_empty() {
            e.title = e.urls.first().cloned().unwrap_or_else(|| "(untitled)".into());
        }
        if let Ok(t) = get(c_ctime).parse() {
            e.created = t;
        }
        if let Ok(t) = get(c_mtime).parse() {
            e.modified = t;
        }
        e.source = Some(format!("protonpass-csv:{}/{}/{}", e.group, e.title, e.login_name()));
        rep.entries.push(e);
    }
    Ok(rep)
}

#[cfg(test)]
pub use tests::SAMPLE_JSON;

#[cfg(test)]
mod tests {
    use super::*;

    pub const SAMPLE_JSON: &str = r#"{
      "version": "1.21.2", "userId": "u1", "encrypted": false,
      "vaults": {
        "share1": {
          "name": "Personal", "description": "",
          "items": [
            {"itemId": "a1", "shareId": "share1", "state": 1, "createTime": 1700000000, "modifyTime": 1700000500,
             "data": {"type": "login",
               "metadata": {"name": "Discord", "note": "main acc", "itemUuid": "x"},
               "extraFields": [{"fieldName": "PIN", "type": "hidden", "data": {"content": "4321"}}],
               "content": {"itemEmail": "me@proton.me", "itemUsername": "", "password": "p@ss,\"word",
                           "urls": ["https://discord.com/login"], "totpUri": "", "passkeys": []}}},
            {"itemId": "a2", "shareId": "share1", "state": 2,
             "data": {"type": "login", "metadata": {"name": "Old"}, "content": {"password": "x"}}},
            {"itemId": "a3", "shareId": "share1", "state": 1,
             "data": {"type": "note", "metadata": {"name": "A note"}, "content": {}}},
            {"itemId": "a4", "shareId": "share1", "state": 1,
             "data": {"type": "login", "metadata": {"name": "Legacy"},
                      "content": {"username": "olduser", "password": "pw2", "urls": []}}}
          ]
        }
      }
    }"#;

    #[test]
    fn json_import() {
        let r = parse_json(SAMPLE_JSON.as_bytes(), false).unwrap();
        assert_eq!(r.entries.len(), 2);
        assert_eq!(r.skipped_trashed, 1);
        assert_eq!(r.skipped_other, vec![("note".to_string(), 1)]);
        let d = &r.entries[0];
        assert_eq!(d.title, "Discord");
        assert_eq!(d.login_name(), "me@proton.me");
        assert_eq!(d.password, "p@ss,\"word");
        assert_eq!(d.group, "Personal");
        assert!(d.notes.contains("PIN: 4321"));
        assert_eq!(d.source.as_deref(), Some("protonpass:share1:a1"));
        assert_eq!(r.entries[1].username, "olduser");
    }

    #[test]
    fn encrypted_json_rejected() {
        let err = parse_json(br#"{"encrypted": true, "vaults": {}}"#, false).unwrap_err();
        assert!(err.to_string().contains("PGP"));
    }

    #[test]
    fn csv_import() {
        let csv = "type,name,url,email,username,password,note,totp,createTime,modifyTime,vault\n\
                   login,Steam,https://store.steampowered.com,,gamer1,\"pa,ss\",,,1700000000,1700000001,Games\n\
                   note,Secret note,,,,,hello,,,,Personal\n";
        let r = parse_csv(csv.as_bytes()).unwrap();
        assert_eq!(r.entries.len(), 1);
        assert_eq!(r.entries[0].password, "pa,ss");
        assert_eq!(r.entries[0].group, "Games");
        assert_eq!(r.entries[0].urls, vec!["https://store.steampowered.com"]);
        assert_eq!(r.skipped_other.len(), 1);
    }
}
