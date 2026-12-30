//! Proton Pass import.
//!
//! Supports the formats Proton Pass exports without a password:
//!   * the unencrypted export ZIP (contains `Proton Pass/data.json`)
//!   * that `data.json` on its own (also what you get after decrypting a PGP export)
//!   * the CSV export
//!
//! The PGP-encrypted export is detected and rejected with instructions,
//! since decrypting it needs your PGP passphrase (Gpg4win on Windows).

use std::io::{Cursor, Read};
use std::path::Path;

use serde_json::Value;
use zeroize::Zeroizing;
use zip::CompressionMethod;
use zip::result::ZipError;

use crate::entry::{Entry, wipe};

/// The most one file in a ZIP may unpack to, so a tiny ZIP can't eat all memory.
const MAX_UNPACKED: usize = 256 * 1024 * 1024;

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

/// Never quotes the file: it's full of passwords.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("{}", PGP_HELP)]
    Pgp,
    #[error("not a valid ZIP file")]
    BadZip,
    #[error("the ZIP is password-protected or uses a compression Ferrokey can't read; unzip it and import data.json")]
    Unsupported,
    #[error("couldn't unpack a file in the ZIP")]
    Unpack,
    #[error("a file in the ZIP unpacks to more than 256 MiB")]
    TooBig,
    #[error("no data.json or CSV found in the ZIP")]
    NothingInZip,
    #[error("not valid Proton Pass JSON (line {line}, column {column})")]
    BadJson { line: usize, column: usize },
    #[error("JSON has no 'vaults' object; is this a Proton Pass export?")]
    NoVaults,
    #[error("CSV has no 'password' column; is this a Proton Pass CSV export?")]
    NoPasswordColumn,
    #[error("the CSV couldn't be read (line {line})")]
    BadCsv { line: u64 },
}

/// Read an export. `name` is the file's name and only tells the format by its extension.
/// `now` dates logins the export has no times for; their `modified` is 0, which `merge` fills in.
pub fn parse(name: &str, bytes: &[u8], include_trash: bool, now: i64) -> Result<ImportReport, ImportError> {
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    match ext.as_str() {
        "zip" => parse_zip(bytes, include_trash, now),
        "csv" => parse_csv(bytes, now),
        "pgp" | "gpg" | "asc" => Err(ImportError::Pgp),
        _ if bytes.starts_with(b"-----BEGIN PGP") => Err(ImportError::Pgp),
        _ => parse_json(bytes, include_trash, now),
    }
}

fn parse_zip(bytes: &[u8], include_trash: bool, now: i64) -> Result<ImportReport, ImportError> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| ImportError::BadZip)?;
    let names: Vec<String> = (0..zip.len())
        .filter_map(|i| zip.by_index_raw(i).ok().and_then(|f| f.name().ok().map(|n| n.to_string())))
        .collect();
    let find = |ext: &str| names.iter().find(|n| n.to_lowercase().ends_with(ext));
    let data_json =
        names.iter().find(|n| n.rsplit(['/', '\\']).next().is_some_and(|f| f.eq_ignore_ascii_case("data.json")));

    let (member, json) = match (data_json.or_else(|| find(".json")), find(".csv")) {
        (Some(n), _) => (n, true),
        (None, Some(n)) => (n, false),
        (None, None) if find(".pgp").is_some() => return Err(ImportError::Pgp),
        (None, None) => return Err(ImportError::NothingInZip),
    };
    let file = zip.by_name(member).map_err(|e| match e {
        ZipError::UnsupportedArchive(_) | ZipError::CompressionMethodNotSupported(_) => ImportError::Unsupported,
        _ => ImportError::Unpack,
    })?;
    // An unknown method would only fail later, as a read error.
    if !matches!(file.compression(), CompressionMethod::Stored | CompressionMethod::Deflated) {
        return Err(ImportError::Unsupported);
    }
    let buf = read_capped(file, MAX_UNPACKED)?;
    if json { parse_json(&buf, include_trash, now) } else { parse_csv(&buf, now) }
}

/// Read everything, up to `cap` bytes. Grows by hand so no unwiped copy is left behind.
fn read_capped(mut reader: impl Read, cap: usize) -> Result<Zeroizing<Vec<u8>>, ImportError> {
    let mut buf = Zeroizing::new(Vec::<u8>::new());
    let mut chunk = Zeroizing::new(vec![0u8; 64 * 1024]);
    loop {
        let n = reader.read(&mut chunk).map_err(|_| ImportError::Unpack)?;
        if n == 0 {
            return Ok(buf);
        }
        let len = buf.len() + n;
        if len > cap {
            return Err(ImportError::TooBig);
        }
        if len > buf.capacity() {
            let mut bigger = Zeroizing::new(Vec::with_capacity(len.max(buf.capacity() * 2).min(cap)));
            bigger.extend_from_slice(&buf);
            buf = bigger;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Every non-empty string in `v`.
fn texts<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::String(t) if !t.is_empty() => out.push(t),
        Value::Array(a) => a.iter().for_each(|v| texts(v, out)),
        Value::Object(o) => o.values().for_each(|v| texts(v, out)),
        _ => {}
    }
}

/// The parsed export, wiped when dropped.
struct Parsed(Value);

impl Drop for Parsed {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

fn parse_json(bytes: &[u8], include_trash: bool, now: i64) -> Result<ImportReport, ImportError> {
    let root =
        Parsed(serde_json::from_slice(bytes).map_err(|e| ImportError::BadJson { line: e.line(), column: e.column() })?);
    if root.0.get("encrypted").and_then(Value::as_bool) == Some(true) {
        return Err(ImportError::Pgp);
    }
    let vaults = root.0.get("vaults").and_then(Value::as_object).ok_or(ImportError::NoVaults)?;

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

            let mut e = Entry::new(s(meta, "name"), now);
            e.group = vault_name.to_string();
            // Newer exports split username/email; older ones only have "username".
            e.username = first_nonempty(&[s(content, "itemUsername"), s(content, "username")]).to_string();
            e.email = s(content, "itemEmail").to_string();
            e.password = s(content, "password").to_string();
            e.totp = s(content, "totpUri").to_string();
            e.urls = content
                .get("urls")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|u| u.as_str().map(String::from)).collect())
                .unwrap_or_default();

            // Custom fields go into the notes so nothing is lost. The first 2FA one may be the login's own.
            let mut lines = Vec::new();
            for f in data.get("extraFields").and_then(Value::as_array).into_iter().flatten() {
                let name = s(f, "fieldName");
                let value = &f["data"];
                if s(f, "type") == "totp" {
                    let seed = first_nonempty(&[s(value, "totpUri"), s(value, "content")]);
                    // Copied only when kept: a spare copy would be dropped unwiped.
                    if e.totp.is_empty() && !seed.is_empty() {
                        e.totp = seed.to_string();
                        continue;
                    }
                }
                // Other kinds, known or not: whatever text they hold.
                let mut found = Vec::new();
                texts(value, &mut found);
                lines.extend(found.into_iter().map(|text| (name, text)));
            }
            // Sized up front: growing would leave unwiped copies behind.
            let note = s(meta, "note");
            let extra: usize = lines.iter().map(|(name, text)| name.len() + text.len() + 3).sum();
            e.notes = String::with_capacity(note.len() + extra);
            e.notes.push_str(note);
            for (name, text) in lines {
                if !e.notes.is_empty() {
                    e.notes.push('\n');
                }
                for part in [name, ": ", text] {
                    e.notes.push_str(part);
                }
            }
            for _ in content.get("passkeys").and_then(Value::as_array).into_iter().flatten() {
                rep.skip_type("passkey");
            }
            if e.title.is_empty() {
                e.title = e.urls.first().cloned().unwrap_or_else(|| "(untitled)".into());
            }
            if let Some(t) = item.get("createTime").and_then(Value::as_i64) {
                e.created = t;
            }
            e.modified = item.get("modifyTime").and_then(Value::as_i64).unwrap_or(0);
            e.source = Some(format!("protonpass:{share_id}:{}", s(item, "itemId")));
            rep.entries.push(e);
        }
    }
    Ok(rep)
}

fn first_nonempty<'a>(opts: &[&'a str]) -> &'a str {
    opts.iter().find(|x| !x.is_empty()).copied().unwrap_or("")
}

fn csv_error(e: csv::Error) -> ImportError {
    ImportError::BadCsv { line: e.position().map_or(1, |p| p.line()) }
}

/// CSV export. Columns are matched by header name, so column order does not matter.
/// Known Proton headers: type,name,url,email,username,password,note,totp,createTime,modifyTime,vault
fn parse_csv(bytes: &[u8], now: i64) -> Result<ImportReport, ImportError> {
    let mut rdr = csv::ReaderBuilder::new().flexible(true).from_reader(bytes);
    let headers: Vec<String> = rdr.headers().map_err(csv_error)?.iter().map(|h| h.trim().to_lowercase()).collect();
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
        return Err(ImportError::NoPasswordColumn);
    }

    let mut rep = ImportReport::default();
    for rec in rdr.records() {
        let rec = rec.map_err(csv_error)?;
        let get = |c: Option<usize>| c.and_then(|i| rec.get(i)).unwrap_or("");
        let kind = get(c_type);
        if !kind.is_empty() && !kind.eq_ignore_ascii_case("login") {
            rep.skip_type(kind);
            continue;
        }
        let mut e = Entry::new(get(c_name), now);
        e.username = get(c_user).to_string();
        e.email = get(c_email).to_string();
        e.password = get(c_pass).to_string();
        e.notes = get(c_note).to_string();
        e.totp = get(c_totp).to_string();
        e.group = get(c_vault).to_string();
        e.urls =
            get(c_url).split([',', ' ', '\n']).map(str::trim).filter(|u| !u.is_empty()).map(String::from).collect();
        if e.title.is_empty() {
            e.title = e.urls.first().cloned().unwrap_or_else(|| "(untitled)".into());
        }
        if let Ok(t) = get(c_ctime).parse() {
            e.created = t;
        }
        e.modified = get(c_mtime).parse().unwrap_or(0);
        e.source = Some(format!("protonpass-csv:{}/{}/{}", e.group, e.title, e.login_name()));
        rep.entries.push(e);
    }
    Ok(rep)
}

#[cfg(test)]
pub use tests::SAMPLE_JSON;

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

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

    fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn fails(name: &str, bytes: &[u8]) -> String {
        parse(name, bytes, false, 0).unwrap_err().to_string()
    }

    fn check_sample(r: &ImportReport) {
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
    fn json_import() {
        let r = parse("data.json", SAMPLE_JSON.as_bytes(), false, 99).unwrap();
        check_sample(&r);
        assert_eq!((r.entries[0].created, r.entries[0].modified), (1700000000, 1700000500));
        // No times in the export: created now, and 0 = not known to be newer than anything.
        assert_eq!((r.entries[1].created, r.entries[1].modified), (99, 0));
    }

    #[test]
    fn trash_can_be_kept() {
        let r = parse("data.json", SAMPLE_JSON.as_bytes(), true, 0).unwrap();
        assert_eq!((r.entries.len(), r.skipped_trashed), (3, 0));
    }

    #[test]
    fn zip_import() {
        let zip = zip_of(&[("Proton Pass/data.json", SAMPLE_JSON)]);
        check_sample(&parse("export.ZIP", &zip, false, 0).unwrap());
    }

    #[test]
    fn zip_holding_a_csv() {
        let zip = zip_of(&[("readme.txt", "hi"), ("Proton Pass/data.csv", "name,password\nA,pw\n")]);
        assert_eq!(parse("export.zip", &zip, false, 0).unwrap().entries[0].password, "pw");
    }

    #[test]
    fn zips_without_an_export() {
        assert!(fails("a.zip", &zip_of(&[("Proton Pass/data.pgp", "x")])).contains("PGP"));
        let e = fails("a.zip", &zip_of(&[("hunter2.txt", "x")]));
        assert!(e.contains("no data.json or CSV") && !e.contains("hunter2"), "{e}");
        assert_eq!(fails("a.zip", b"hunter2"), "not a valid ZIP file");
    }

    #[test]
    fn data_json_is_picked_over_other_files() {
        let other = r#"{"vaults": {}}"#;
        let zip = zip_of(&[("a.csv", "name,password\nA,pw\n"), ("manifest.json", other), ("x/Data.json", SAMPLE_JSON)]);
        check_sample(&parse("a.zip", &zip, false, 0).unwrap());
        let zip = zip_of(&[("a.csv", "name,password\nA,pw\n"), ("export.json", SAMPLE_JSON)]);
        check_sample(&parse("a.zip", &zip, false, 0).unwrap());
    }

    /// A ZIP of one stored file, with the flags and compression method then overwritten.
    fn patched_zip(flags: u8, method: u8) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("data.json", options).unwrap();
        zip.write_all(b"hunter2").unwrap();
        let mut bytes = zip.finish().unwrap().into_inner();
        // (signature, where the flags are; the method follows them)
        for (sig, at) in [(b"PK\x03\x04", 6), (b"PK\x01\x02", 8)] {
            let start = bytes.windows(4).position(|w| w == sig).unwrap();
            bytes[start + at] |= flags;
            bytes[start + at + 2] = method;
        }
        bytes
    }

    #[test]
    fn zips_we_cannot_read_say_why() {
        // Password protected, AES, bzip2, zstd.
        for (flags, method) in [(1, 0), (1, 99), (0, 12), (0, 93)] {
            let e = fails("a.zip", &patched_zip(flags, method));
            assert!(e.contains("password-protected or uses a compression") && !e.contains("hunter2"), "{e}");
        }
    }

    fn one_item(content: &str, extra: &str) -> ImportReport {
        let json = format!(
            r#"{{"vaults": {{"s": {{"name": "V", "items": [{{"itemId": "i", "data": {{"type": "login",
               "metadata": {{"name": "A", "note": "my note"}}, "content": {content}, "extraFields": {extra}}}}}]}}}}}}"#
        );
        parse("data.json", json.as_bytes(), false, 0).unwrap()
    }

    #[test]
    fn extra_fields_keep_every_secret() {
        let extra = r#"[
            {"fieldName": "2FA", "type": "totp", "data": {"totpUri": "SEEDONE"}},
            {"fieldName": "Backup", "type": "totp", "data": {"totpUri": "SEEDTWO"}},
            {"fieldName": "Older", "type": "totp", "data": {"content": "SEEDTHREE"}},
            {"fieldName": "PIN", "type": "hidden", "data": {"content": "4321"}},
            {"fieldName": "Since", "type": "timestamp", "data": {"timestamp": "2020-01-01"}},
            {"fieldName": "Empty", "type": "text", "data": {"content": ""}}
        ]"#;
        let r = one_item("{}", extra);
        let e = &r.entries[0];
        assert_eq!(e.totp, "SEEDONE");
        assert_eq!(e.notes, "my note\nBackup: SEEDTWO\nOlder: SEEDTHREE\nPIN: 4321\nSince: 2020-01-01");

        // The login's own 2FA comes first.
        let r = one_item(r#"{"totpUri": "MAIN"}"#, extra);
        assert_eq!(r.entries[0].totp, "MAIN");
        assert!(r.entries[0].notes.contains("2FA: SEEDONE"));
    }

    #[test]
    fn passkeys_are_reported_as_left_behind() {
        let r = one_item(r#"{"passkeys": [{"keyId": "a"}, {"keyId": "b"}]}"#, "[]");
        assert_eq!((r.entries.len(), r.skipped_other), (1, vec![("passkey".to_string(), 2)]));
        assert!(one_item(r#"{"passkeys": []}"#, "[]").skipped_other.is_empty());
    }

    #[test]
    fn reading_stops_at_the_cap() {
        let data: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        assert_eq!(*read_capped(&data[..], data.len()).unwrap(), data);
        assert!(matches!(read_capped(&data[..], data.len() - 1), Err(ImportError::TooBig)));
        // An endless stream must stop too.
        assert!(matches!(read_capped(std::io::repeat(0), 1000), Err(ImportError::TooBig)));
        assert_eq!(MAX_UNPACKED, 256 * 1024 * 1024);
    }

    #[test]
    fn pgp_exports_are_rejected_with_help() {
        for name in ["data.pgp", "data.GPG", "data.asc"] {
            assert!(fails(name, b"x").contains("Gpg4win"), "{name}");
        }
        assert!(fails("data.json", b"-----BEGIN PGP MESSAGE-----\n").contains("Gpg4win"));
    }

    #[test]
    fn encrypted_json_rejected() {
        assert!(fails("data.json", br#"{"encrypted": true, "vaults": {}}"#).contains("PGP"));
    }

    #[test]
    fn errors_do_not_quote_the_file() {
        let e = fails("data.json", br#"{"password": "hunter2", hunter2}"#);
        assert!(e.starts_with("not valid Proton Pass JSON (line 1") && !e.contains("hunter2"), "{e}");
        let e = fails("data.json", br#""hunter2""#);
        assert!(e.contains("no 'vaults' object") && !e.contains("hunter2"), "{e}");
        let e = fails("data.csv", b"name,hunter2\n");
        assert!(e.contains("no 'password' column") && !e.contains("hunter2"), "{e}");
        let e = fails("data.csv", b"name,password\nA,pw\nB,hunter2\xff\n");
        assert_eq!(e, "the CSV couldn't be read (line 3)");
    }

    #[test]
    fn csv_import() {
        let csv = "type,name,url,email,username,password,note,totp,createTime,modifyTime,vault\n\
                   login,Steam,https://store.steampowered.com,,gamer1,\"pa,ss\",,,1700000000,1700000001,Games\n\
                   note,Secret note,,,,,hello,,,,Personal\n";
        let r = parse("export.csv", csv.as_bytes(), false, 0).unwrap();
        assert_eq!(r.entries.len(), 1);
        let e = &r.entries[0];
        assert_eq!(e.password, "pa,ss");
        assert_eq!(e.group, "Games");
        assert_eq!(e.urls, vec!["https://store.steampowered.com"]);
        assert_eq!((e.created, e.modified), (1700000000, 1700000001));
        assert_eq!(e.source.as_deref(), Some("protonpass-csv:Games/Steam/gamer1"));
        assert_eq!(r.skipped_other.len(), 1);
    }
}
