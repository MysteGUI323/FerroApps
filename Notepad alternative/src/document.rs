//! Loading and saving files: text encodings and line endings.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineEnding {
    CrLf,
    Lf,
    Cr,
}

impl LineEnding {
    pub const ALL: [Self; 3] = [Self::CrLf, Self::Lf, Self::Cr];

    pub fn label(self) -> &'static str {
        match self {
            Self::CrLf => "Windows (CRLF)",
            Self::Lf => "Unix (LF)",
            Self::Cr => "Macintosh (CR)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Ansi,
}

impl Encoding {
    pub const ALL: [Self; 5] = [Self::Utf8, Self::Utf8Bom, Self::Utf16Le, Self::Utf16Be, Self::Ansi];

    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 with BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::Ansi => "ANSI",
        }
    }
}

/// The open document. `text` always uses `\n` internally; the original
/// line ending is restored when saving.
pub struct Document {
    pub text: String,
    pub path: Option<PathBuf>,
    pub encoding: Encoding,
    pub line_ending: LineEnding,
    pub modified: bool,
}

impl Default for Document {
    fn default() -> Self {
        Self { text: String::new(), path: None, encoding: Encoding::Utf8, line_ending: LineEnding::CrLf, modified: false }
    }
}

impl Document {
    pub fn display_name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or_else(|| "Untitled".to_owned(), |n| n.to_string_lossy().into_owned())
    }

    pub fn open(path: &Path) -> std::io::Result<Self> {
        let bytes = std::fs::read(path)?;
        let (text, encoding, line_ending) = decode(&bytes);
        Ok(Self { text, path: Some(path.to_owned()), encoding, line_ending, modified: false })
    }

    /// Writes the file. Returns `true` if some characters could not be represented
    /// in the chosen encoding (only possible with ANSI).
    pub fn save_to(&self, path: &Path) -> std::io::Result<bool> {
        let (bytes, lossy) = encode(&self.text, self.encoding, self.line_ending);
        write_atomic(path, &bytes)?;
        Ok(lossy)
    }
}

/// Write to a temporary file next to the target, then swap it in, so a crash
/// mid-save never leaves a half-written file behind.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = path.file_name().map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
    let tmp = dir.join(format!(".{name}.ferronote-tmp"));
    std::fs::write(&tmp, bytes)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        // Some locations (network shares, locked files) refuse the rename: fall back to a direct write.
        return std::fs::write(path, bytes).map_err(|_| e);
    }
    Ok(())
}

pub fn decode(bytes: &[u8]) -> (String, Encoding, LineEnding) {
    let (raw, enc) = if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        (String::from_utf8_lossy(rest).into_owned(), Encoding::Utf8Bom)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        (decode_utf16(rest, false), Encoding::Utf16Le)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        (decode_utf16(rest, true), Encoding::Utf16Be)
    } else if let Ok(s) = std::str::from_utf8(bytes) {
        (s.to_owned(), Encoding::Utf8)
    } else {
        let (s, _, _) = encoding_rs::WINDOWS_1252.decode(bytes);
        (s.into_owned(), Encoding::Ansi)
    };
    let le = detect_line_ending(&raw);
    (crate::editing::normalize_newlines(&raw), enc, le)
}

fn decode_utf16(bytes: &[u8], big_endian: bool) -> String {
    let units = bytes.chunks_exact(2).map(|c| if big_endian { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) });
    char::decode_utf16(units).map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}

fn detect_line_ending(s: &str) -> LineEnding {
    let crlf = s.matches("\r\n").count();
    let lf = s.matches('\n').count() - crlf;
    let cr = s.matches('\r').count() - crlf;
    // No line breaks at all also lands here: CRLF is the Windows default.
    if crlf >= lf && crlf >= cr {
        LineEnding::CrLf
    } else if lf >= cr {
        LineEnding::Lf
    } else {
        LineEnding::Cr
    }
}

pub fn encode(text: &str, enc: Encoding, le: LineEnding) -> (Vec<u8>, bool) {
    let t = match le {
        LineEnding::Lf => text.to_owned(),
        LineEnding::CrLf => text.replace('\n', "\r\n"),
        LineEnding::Cr => text.replace('\n', "\r"),
    };
    match enc {
        Encoding::Utf8 => (t.into_bytes(), false),
        Encoding::Utf8Bom => {
            let mut v = vec![0xEF, 0xBB, 0xBF];
            v.extend_from_slice(t.as_bytes());
            (v, false)
        }
        Encoding::Utf16Le => {
            let mut v = vec![0xFF, 0xFE];
            v.extend(t.encode_utf16().flat_map(u16::to_le_bytes));
            (v, false)
        }
        Encoding::Utf16Be => {
            let mut v = vec![0xFE, 0xFF];
            v.extend(t.encode_utf16().flat_map(u16::to_be_bytes));
            (v, false)
        }
        Encoding::Ansi => {
            let (bytes, _, lossy) = encoding_rs::WINDOWS_1252.encode(&t);
            (bytes.into_owned(), lossy)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_every_encoding_and_line_ending() {
        let text = "héllo\nwörld €\n";
        for enc in Encoding::ALL {
            for le in LineEnding::ALL {
                let (bytes, lossy) = encode(text, enc, le);
                assert!(!lossy);
                let (back, enc2, le2) = decode(&bytes);
                assert_eq!(back, text, "{enc:?} {le:?}");
                assert_eq!(le2, le);
                // Plain UTF-8 and ANSI can't be told apart from the bytes alone when the text is ASCII,
                // but this text isn't ASCII, so detection must be exact.
                assert_eq!(enc2, enc);
            }
        }
    }

    #[test]
    fn mixed_line_endings_pick_majority() {
        let (t, _, le) = decode(b"a\nb\nc\r\n");
        assert_eq!(t, "a\nb\nc\n");
        assert_eq!(le, LineEnding::Lf);
    }

    #[test]
    fn saves_and_reopens() {
        let dir = std::env::temp_dir().join(format!("ferronote-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("note.txt");
        let doc = Document { text: "one\ntwo".into(), ..Default::default() };
        doc.save_to(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"one\r\ntwo");
        let back = Document::open(&path).unwrap();
        assert_eq!(back.text, "one\ntwo");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
