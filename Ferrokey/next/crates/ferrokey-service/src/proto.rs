//! What the service is asked and answers, and how that travels: one JSON object per line.
//!
//! Logins and passwords pass through here, so every buffer is wiped and `Debug` shows only which kind of
//! message it is.

use std::fmt;
use std::io::{self, BufRead, Read};
use std::path::PathBuf;

use ferrokey_core::edit::Fields;
use ferrokey_core::entry::MatchRule;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

/// The longest request, in bytes. Answers aren't limited: a list of every login may well be longer.
pub const MAX_LINE: usize = 1024 * 1024;

/// An answer carries the id of its request, or 0 if that couldn't be read.
#[derive(Debug, Serialize, Deserialize)]
pub struct Envelope<T> {
    pub id: u64,
    pub body: T,
}

#[derive(Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)] // one at a time, soon gone
pub enum Request {
    Status,
    /// Makes the vault. Also counts as the caller's `Unlock` or `Auth`.
    Create {
        password: Zeroizing<String>,
    },
    /// Command line only: opens the vault for this connection.
    Auth {
        password: Zeroizing<String>,
    },
    /// Window only, like `Lock`.
    Unlock {
        password: Zeroizing<String>,
    },
    Lock,
    /// An empty query lists everything.
    List {
        query: String,
    },
    Get {
        id: Uuid,
    },
    /// `before` is what `Get` returned when editing began: only the fields that differ from it are written.
    /// None = write them all.
    Put {
        id: Uuid,
        before: Option<Fields>,
        after: Fields,
    },
    Delete {
        id: Uuid,
    },
    /// `file` is a full path.
    Import {
        file: PathBuf,
        include_trash: bool,
    },
    MatchWindow {
        exe_path: String,
        title: String,
    },
    ChangePassword {
        new: Zeroizing<String>,
    },
}

#[derive(Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum Reply {
    Ok,
    /// Done, but there's something the user should know. Only `ChangePassword` gives it: the new password counts,
    /// but the old backup, which opens with the old one, couldn't be deleted.
    Warning(String),
    /// `locked` is the window's side. It stays true when only a command line has the vault open.
    /// Neither `exists` nor `locked` means the open vault's file is gone: it can still be read, from memory, but not
    /// changed. The user should be warned, as locking or closing Ferrokey may lose the last copy.
    Status {
        exists: bool,
        locked: bool,
        vault: PathBuf,
        /// The backup beside it, if there is one. Whether it can be opened isn't known.
        #[serde(default)]
        backup: Option<PathBuf>,
    },
    List(Vec<Summary>),
    Login {
        fields: Fields,
        created: i64,
        modified: i64,
    },
    /// `change` is added, updated or unchanged.
    Saved {
        id: Uuid,
        change: String,
    },
    /// `unchanged` and `kept` as in `import::MergeStats`: a login that was only partly taken is in both `updated`
    /// and `kept`.
    Imported {
        found: usize,
        added: usize,
        updated: usize,
        unchanged: usize,
        kept: usize,
        skipped_trashed: usize,
        skipped_other: Vec<(String, usize)>,
    },
    /// Login, score, and whether one of its rules matched (not a guess), best first. `winner` can be typed without
    /// asking.
    Matches {
        list: Vec<(Uuid, u32, bool)>,
        winner: Option<Uuid>,
    },
}

/// A login without its secrets.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub id: Uuid,
    pub title: String,
    pub login_name: String,
    pub group: String,
    /// The first one.
    pub url: String,
    /// For showing only: fields from a newer version are left out. Edit the ones `Get` returns.
    pub rules: Vec<MatchRule>,
    pub has_totp: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Code {
    /// The window has to unlock first.
    Locked,
    /// The command line has to `Auth` first, or the caller may never do this.
    NotAllowed,
    WrongPassword,
    NoVault,
    NotFound,
    Invalid,
    /// Another program changed or replaced the vault. The message says which, and what to do.
    ChangedOutside,
    Failed,
}

/// `message` is for the user, and never quotes a secret.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Failure {
    pub code: Code,
    pub message: String,
}

pub type Response = Result<Reply, Failure>;

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Request::Status => "Status",
            Request::Create { .. } => "Create(..)",
            Request::Auth { .. } => "Auth(..)",
            Request::Unlock { .. } => "Unlock(..)",
            Request::Lock => "Lock",
            Request::List { .. } => "List(..)",
            Request::Get { .. } => "Get(..)",
            Request::Put { .. } => "Put(..)",
            Request::Delete { .. } => "Delete(..)",
            Request::Import { .. } => "Import(..)",
            Request::MatchWindow { .. } => "MatchWindow(..)",
            Request::ChangePassword { .. } => "ChangePassword(..)",
        })
    }
}

impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Reply::Ok => "Ok",
            Reply::Warning(_) => "Warning(..)",
            Reply::Status { .. } => "Status(..)",
            Reply::List(_) => "List(..)",
            Reply::Login { .. } => "Login(..)",
            Reply::Saved { .. } => "Saved(..)",
            Reply::Imported { .. } => "Imported(..)",
            Reply::Matches { .. } => "Matches(..)",
        })
    }
}

/// The message as a line, ending included. Its buffer is sized up front: one that grew would leave unwiped
/// copies behind. Write it straight to the pipe, not through a `BufWriter`, for the same reason.
pub fn to_line(message: &impl Serialize) -> io::Result<Zeroizing<Vec<u8>>> {
    struct Length(usize);
    impl io::Write for Length {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut len = Length(1);
    serde_json::to_writer(&mut len, message)?;
    let mut line = Zeroizing::new(Vec::with_capacity(len.0));
    serde_json::to_writer(&mut *line, message)?;
    line.push(b'\n');
    Ok(line)
}

/// The next line without its ending, or None at the end. `InvalidData` = it's longer than `max` bytes, found out
/// without reading the rest of it.
pub fn read_line(from: &mut impl BufRead, max: usize) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    let mut line = Zeroizing::new(Vec::new());
    loop {
        let chunk = match from.fill_buf() {
            Ok(chunk) => chunk,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            return Ok((!line.is_empty()).then_some(line));
        }
        let end = chunk.iter().position(|b| *b == b'\n');
        let part = &chunk[..end.unwrap_or(chunk.len())];
        let len = line.len() + part.len();
        if len > max {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the line is too long"));
        }
        if len > line.capacity() {
            // By hand, so the old buffer is wiped.
            let mut bigger = Zeroizing::new(Vec::with_capacity(len.max(line.capacity() * 2)));
            bigger.extend_from_slice(&line);
            line = bigger;
        }
        line.extend_from_slice(part);
        let used = part.len() + usize::from(end.is_some());
        from.consume(used);
        if end.is_some() {
            return Ok(Some(line));
        }
    }
}

/// Like `BufReader`, but wipes what has been read from its buffer. Both ends of a connection should read through one.
pub struct Reader<R> {
    from: R,
    buf: Zeroizing<Vec<u8>>,
    /// The part of `buf` that's still to be handed out.
    start: usize,
    end: usize,
}

impl<R> Reader<R> {
    pub fn new(from: R) -> Self {
        Self { from, buf: Zeroizing::new(vec![0; 8 * 1024]), start: 0, end: 0 }
    }
}

impl<R: Read> Read for Reader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.fill_buf()?.read(out)?;
        self.consume(n);
        Ok(n)
    }
}

impl<R: Read> BufRead for Reader<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.start == self.end {
            (self.start, self.end) = (0, 0);
            self.end = self.from.read(&mut self.buf)?;
        }
        Ok(&self.buf[self.start..self.end])
    }

    fn consume(&mut self, n: usize) {
        let from = self.start;
        self.start = (from + n).min(self.end);
        // At once, because a connection may then stay idle for minutes.
        self.buf[from..self.start].zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_read_is_wiped_at_once() {
        let mut r = Reader::new(&b"zebra\nnext"[..]);
        assert_eq!(read_line(&mut r, 100).unwrap().unwrap().as_slice(), b"zebra");
        assert_eq!(&r.buf[..10], b"\0\0\0\0\0\0next");
    }
}
