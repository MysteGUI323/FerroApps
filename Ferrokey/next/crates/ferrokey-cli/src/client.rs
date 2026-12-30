//! The connection to the tray program, which owns the vault.

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::time::{Duration, Instant};
use std::{env, thread};

use anyhow::{Context, Result, anyhow, bail};
use ferrokey_os::{pipe, program};
use ferrokey_service::identity;
use ferrokey_service::proto::{
    Code, Envelope, MAX_LINE, Reader, Reply, Request, Response, Summary, read_line, to_line,
};
use uuid::Uuid;

/// How long the tray program may take to start.
const STARTING: Duration = Duration::from_secs(8);
/// If it ends at once, another copy was probably just starting, and that one answers soon.
const OTHER_COPY: Duration = Duration::from_secs(3);

pub struct Client {
    /// The same connection twice. Unbuffered both ways: only `Reader` wipes what passes through.
    requests: File,
    answers: Reader<File>,
    last_id: u64,
    /// The master password was accepted on this connection.
    signed_in: bool,
}

impl Client {
    /// Connect to the tray program beside this one, and start it first if it isn't running.
    pub fn connect() -> Result<Self> {
        let tray = env::current_exe().context("can't tell where this program is")?.with_file_name("ferrokey-gui.exe");
        Self::over(connect_or_start(&identity::pipe_name(), &tray)?)
    }

    fn over(conn: File) -> Result<Self> {
        let answers = Reader::new(conn.try_clone().context("can't use the connection to Ferrokey")?);
        Ok(Self { requests: conn, answers, last_id: 0, signed_in: false })
    }

    /// The error says it if a change may have been saved all the same.
    pub fn ask(&mut self, r: Request) -> Result<Reply> {
        let change = matches!(
            r,
            Request::Create { .. }
                | Request::Put { .. }
                | Request::Delete { .. }
                | Request::Import { .. }
                | Request::ChangePassword { .. }
        );
        let signs_in = matches!(r, Request::Create { .. } | Request::Auth { .. });
        let lost = |why: &str| match change {
            true => anyhow!("{why}. The change may or may not have been saved: check before you run this again"),
            false => anyhow!("{why}; please try again"),
        };
        self.last_id += 1;
        let id = self.last_id;
        // Without the reason: it could quote what was sent.
        let line = to_line(&Envelope { id, body: r }).map_err(|_| anyhow!("this can't be sent to Ferrokey"))?;
        // The service would hang up in the middle of it.
        if line.len() - 1 > MAX_LINE {
            bail!("this is more than the 1 MiB Ferrokey takes at once; nothing was changed");
        }
        let answer = self.requests.write_all(&line).and_then(|()| read_line(&mut self.answers, usize::MAX));
        let Ok(Some(answer)) = answer else { return Err(lost("the connection to Ferrokey broke off")) };
        match serde_json::from_slice::<Envelope<Response>>(&answer) {
            Ok(Envelope { id: of, body: Ok(reply) }) if of == id => {
                self.signed_in |= signs_in;
                Ok(reply)
            }
            // 0: it couldn't even read the request.
            Ok(Envelope { id: of, body: Err(failure) }) if of == id || of == 0 => match failure.code {
                // The password was given, so the message, which asks for it, would only confuse.
                Code::NotAllowed | Code::Locked if self.signed_in => {
                    let saved = if change { "; nothing was saved" } else { "" };
                    Err(anyhow!("Ferrokey was locked meanwhile{saved}. Run the command again."))
                }
                _ => Err(anyhow!(failure.message)),
            },
            _ => Err(lost("Ferrokey's answer wasn't complete, or its programs are from different versions")),
        }
    }
}

fn connect_or_start(name: &str, tray: &Path) -> Result<File> {
    if let Some(conn) = try_connect(name, tray)? {
        return Ok(conn);
    }
    let started = program::start(tray, "--tray").with_context(|| format!("can't start {}", tray.display()))?;
    let start = Instant::now();
    let mut ended = None;
    loop {
        thread::sleep(Duration::from_millis(20));
        if let Some(conn) = try_connect(name, tray)? {
            return Ok(conn);
        }
        if ended.is_none() && started.has_ended() {
            ended = Some(Instant::now());
        }
        if ended.is_some_and(|at| at.elapsed() >= OTHER_COPY) {
            bail!("Ferrokey's tray program ended right after it was started; if it showed a message, that says why");
        }
        if start.elapsed() >= STARTING {
            bail!(
                "Ferrokey's tray program was started but doesn't answer; if it shows a message, that says why, \
                 otherwise try again in a moment"
            );
        }
    }
}

/// None = nobody has the name, so the tray program isn't running.
fn try_connect(name: &str, tray: &Path) -> Result<Option<File>> {
    match pipe::connect(name, tray) {
        Ok(conn) => Ok(Some(conn)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) if e.kind() == ErrorKind::PermissionDenied => bail!(
            "another program answers in place of {}, so nothing was sent to it. If it's a Ferrokey from another \
             folder, choose Quit in its tray menu first",
            tray.display()
        ),
        Err(e) => Err(e).context("can't connect to Ferrokey"),
    }
}

/// The first part of the id, for showing and typing.
pub fn short(id: Uuid) -> String {
    id.simple().to_string()[..8].to_string()
}

/// Find one login by the start of its id, with or without hyphens, or its exact title. All in any case.
pub fn resolve<'a>(all: &'a [Summary], needle: &str) -> Result<&'a Summary> {
    let n = needle.to_lowercase();
    let id_fits = |id: Uuid| id.simple().to_string().starts_with(&n) || id.to_string().starts_with(&n);
    let fits = |s: &&Summary| id_fits(s.id) || s.title.to_lowercase() == n;
    // Nothing at all would fit every id, and `rm` with an empty script variable would delete the only login.
    match all.iter().filter(|s| !n.is_empty() && fits(s)).collect::<Vec<_>>()[..] {
        [one] => Ok(one),
        [] => bail!("no entry matches '{needle}' (use `ferrokey list` to see ids)"),
        ref several => {
            let line = |s: &&Summary| format!("  {}  {} ({})", short(s.id), s.title, s.login_name);
            let lines: Vec<String> = several.iter().map(line).collect();
            bail!("'{needle}' matches several entries, use the id instead:\n{}", lines.join("\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use ferrokey_service::proto::Failure;
    use zeroize::Zeroizing;

    use super::*;

    fn login(id: u128, title: &str) -> Summary {
        Summary {
            id: Uuid::from_u128(id << 96),
            title: title.into(),
            login_name: format!("{title}-user"),
            group: String::new(),
            url: String::new(),
            rules: Vec::new(),
            has_totp: false,
        }
    }

    #[test]
    fn resolve_by_id_or_title() {
        let all = [login(0xABCD_1111, "Discord"), login(0xABCE_2222, "Bänk 🔑"), login(0x1234_5678, "bänk 🔑")];
        let id = |needle| resolve(&all, needle).map(|s| s.id).map_err(|e| e.to_string());
        for needle in ["abcd", "ABCD1111", "abcd1111000000000000000000000000", "discord", "DISCORD"] {
            assert_eq!(id(needle), Ok(all[0].id), "{needle}");
        }
        // As `show` prints it, whole or only the start.
        for needle in ["abcd1111-0000-0000-0000-000000000000", "abcd1111-", "ABCD1111-0000-00"] {
            assert_eq!(id(needle), Ok(all[0].id), "{needle}");
        }
        for nothing in ["disc", "bcd", "abcd1112", " discord", "-", "ab-cd", "abcd1111-0001"] {
            assert_eq!(id(nothing), Err(format!("no entry matches '{nothing}' (use `ferrokey list` to see ids)")));
        }
        assert!(resolve(&all[..1], "").is_err());
        let several = id("abc").unwrap_err();
        assert!(several.contains("several") && several.contains("  abcd1111  Discord (Discord-user)"), "{several}");
        assert!(several.contains("abce2222") && !several.contains("12345678"), "{several}");
        let same_title = id("BÄNK 🔑").unwrap_err();
        assert!(same_title.contains("abce2222") && same_title.contains("12345678"), "{same_title}");
    }

    /// A client for a tray program that reads one request, then does this.
    fn client(answer: impl Fn(Envelope<Request>, File) + Send + Sync + 'static) -> Client {
        let name = format!("ferrokey-test-{}", Uuid::new_v4());
        pipe::listen(&name, move |conn, _| {
            let line = read_line(&mut Reader::new(&conn), MAX_LINE).unwrap().unwrap();
            answer(serde_json::from_slice(&line).unwrap(), conn);
        })
        .unwrap();
        Client::over(pipe::connect(&name, &env::current_exe().unwrap()).unwrap()).unwrap()
    }

    fn respond(mut conn: &File, id: u64, body: Response) {
        conn.write_all(&to_line(&Envelope { id, body }).unwrap()).unwrap();
        // Until the client has read it and is gone.
        let _ = conn.read(&mut [0]);
    }

    fn delete() -> Request {
        Request::Delete { id: Uuid::nil() }
    }

    #[test]
    fn answers_and_refusals_arrive() {
        let long = "ä".repeat(MAX_LINE);
        let refusal = |message: &str| Err(Failure { code: Code::Failed, message: message.into() });
        let text = long.clone();
        let mut c = client(move |r, conn| respond(&conn, r.id, Ok(Reply::Warning(text.clone()))));
        assert!(matches!(c.ask(Request::Status), Ok(Reply::Warning(w)) if w == long));
        let mut c = client(move |r, conn| respond(&conn, r.id, refusal("no such login")));
        assert_eq!(c.ask(delete()).unwrap_err().to_string(), "no such login");
        let mut c = client(move |_, conn| respond(&conn, 0, refusal("what?")));
        assert_eq!(c.ask(delete()).unwrap_err().to_string(), "what?");
    }

    #[test]
    fn being_locked_out_after_signing_in_is_explained() {
        let auth = || Request::Auth { password: Zeroizing::new("zebra".into()) };
        for code in [Code::NotAllowed, Code::Locked] {
            // Lets the client in once, and then refuses everything.
            let name = format!("ferrokey-test-{}", Uuid::new_v4());
            pipe::listen(&name, move |mut conn, _| {
                let mut requests = Reader::new(conn.try_clone().unwrap());
                while let Ok(Some(line)) = read_line(&mut requests, MAX_LINE) {
                    let r: Envelope<Request> = serde_json::from_slice(&line).unwrap();
                    let refusal = Failure { code, message: "the password is needed first".into() };
                    let body = if matches!(r.body, Request::Auth { .. }) { Ok(Reply::Ok) } else { Err(refusal) };
                    conn.write_all(&to_line(&Envelope { id: r.id, body }).unwrap()).unwrap();
                }
            })
            .unwrap();
            let mut c = Client::over(pipe::connect(&name, &env::current_exe().unwrap()).unwrap()).unwrap();
            let mut refused = |r| c.ask(r).unwrap_err().to_string();
            assert_eq!(refused(delete()), "the password is needed first");
            c.ask(auth()).unwrap();
            let mut refused = |r| c.ask(r).unwrap_err().to_string();
            assert_eq!(refused(delete()), "Ferrokey was locked meanwhile; nothing was saved. Run the command again.");
            let read = refused(Request::Get { id: Uuid::nil() });
            assert_eq!(read, "Ferrokey was locked meanwhile. Run the command again.");
        }
    }

    #[test]
    fn a_lost_answer_to_a_change_leaves_it_open() {
        let mut c = client(|_, _| {});
        let e = c.ask(delete()).unwrap_err().to_string();
        assert!(e.contains("broke off") && e.contains("may or may not have been saved"), "{e}");
        // Only half of an answer, or somebody else's.
        let mut c = client(|_, mut conn| conn.write_all(b"{\"id\":1,\"body\":{\"zebra").unwrap());
        let e = c.ask(delete()).unwrap_err().to_string();
        assert!(e.contains("may or may not have been saved") && !e.contains("zebra"), "{e}");
        let mut c = client(|r, conn| respond(&conn, r.id + 1, Ok(Reply::Ok)));
        assert!(c.ask(delete()).unwrap_err().to_string().contains("may or may not"));

        let mut c = client(|_, _| {});
        let e = c.ask(Request::Status).unwrap_err().to_string();
        assert!(e.contains("broke off") && !e.contains("saved"), "{e}");
    }

    #[test]
    fn too_much_is_refused_before_it_is_sent() {
        let mut c = client(|_, _| panic!("it was sent"));
        let e = c.ask(Request::List { query: "x".repeat(MAX_LINE) }).unwrap_err().to_string();
        assert!(e.contains("nothing was changed"), "{e}");
    }
}
