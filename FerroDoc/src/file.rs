//! Opening and saving files on disk.

use std::path::Path;

use crate::docx;
use crate::edit::Editor;
use crate::model::Doc;

pub struct Opened {
    pub doc: Doc,
    /// What the file holds that FerroDoc can't keep.
    pub lost: Vec<String>,
    /// Save must ask for a new name: the original isn't an ordinary `.docx`.
    pub copy: bool,
}

pub fn open(path: &Path) -> Result<Opened, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Could not open {}:\n{e}", path.display()))?;
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if ["txt", "text", "md", "log"].contains(&ext.as_str()) {
        let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes)).into_owned();
        let mut e = Editor::new(Doc::default());
        e.type_text(&text);
        return Ok(Opened { doc: e.doc, lost: Vec::new(), copy: true });
    }
    let (doc, lost) = docx::read(&bytes).map_err(|e| format!("Could not open {}:\n{e}", path.display()))?;
    Ok(Opened { doc, lost, copy: ext != "docx" })
}

pub fn save(path: &Path, doc: &Doc) -> Result<(), String> {
    write_atomic(path, &docx::write(doc)?).map_err(|e| format!("Could not save {}:\n{e}", path.display()))
}

/// Write to a temporary file next to the target, then swap it in, so a crash
/// mid-save never leaves a half-written file behind.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = path.file_name().map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
    let tmp = dir.join(format!(".{name}.ferrodoc-tmp"));
    std::fs::write(&tmp, bytes)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        // Some locations (network shares) refuse the rename: fall back to a direct write.
        let direct = std::fs::write(path, bytes);
        _ = std::fs::remove_file(&tmp);
        return direct.map_err(|_| e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_open_and_errors() {
        let dir = std::env::temp_dir().join(format!("ferrodoc-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let doc = crate::docx::full_example();
        let path = dir.join("a b.docx");
        save(&path, &doc).unwrap();
        save(&path, &doc).unwrap();
        let back = open(&path).unwrap();
        assert!(back.lost.is_empty() && !back.copy);
        assert_eq!(back.doc.body.paras.len(), doc.body.paras.len());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::write(dir.join("t.txt"), "one\r\ntwo").unwrap();
        let t = open(&dir.join("t.txt")).unwrap();
        assert!(t.copy && t.doc.body.paras.len() == 2);
        std::fs::write(&path, "nonsense").unwrap();
        assert!(open(&path).is_err() && open(&dir.join("none.docx")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
