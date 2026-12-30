//! The thread that owns the service, and what serves one connection to it.

use std::io::{self, BufRead, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::proto::{Code, Envelope, Failure, MAX_LINE, Request, Response, read_line, to_line};
use crate::service::{ClientId, Role, Service};

const TICK: Duration = Duration::from_secs(1);

#[allow(clippy::large_enum_variant)] // few wait at a time
enum Message {
    Connect(Role, Sender<ClientId>),
    Disconnect(ClientId),
    Ask(ClientId, Request, Sender<Response>),
    Lock,
    #[cfg(test)]
    With(Box<dyn FnOnce(&mut Service) + Send>),
}

/// Reaches the service from any thread. The service ends when the last one is dropped.
#[derive(Clone)]
pub struct Handle {
    to_service: Sender<Message>,
    unlocked: Arc<AtomicBool>,
}

/// Run the service on a thread of its own.
pub fn spawn(service: Service) -> Handle {
    let (to_service, messages) = mpsc::channel();
    let unlocked = Arc::new(AtomicBool::new(service.unlocked()));
    let handle = Handle { to_service, unlocked: unlocked.clone() };
    thread::spawn(move || run(service, messages, &unlocked));
    handle
}

fn run(mut service: Service, messages: Receiver<Message>, unlocked: &AtomicBool) {
    let mut next_tick = Instant::now() + TICK;
    loop {
        // An answer is only sent once `unlocked` agrees with it.
        let mut answer: Option<(Sender<Response>, Response)> = None;
        match messages.recv_timeout(next_tick.saturating_duration_since(Instant::now())) {
            Ok(Message::Connect(role, reply)) => {
                if let Some(id) = guarded(&mut service, |s| s.connect(role)) {
                    let _ = reply.send(id);
                }
            }
            Ok(Message::Disconnect(c)) => {
                guarded(&mut service, |s| s.disconnect(c));
            }
            Ok(Message::Ask(c, req, reply)) => {
                let response = guarded(&mut service, |s| s.handle(c, req, Instant::now()));
                answer = Some((reply, response.unwrap_or_else(|| Err(crashed()))));
            }
            Ok(Message::Lock) => service.lock(),
            #[cfg(test)]
            Ok(Message::With(f)) => f(&mut service),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        // Not only on a timeout: with enough requests there'd never be one.
        if Instant::now() >= next_tick {
            guarded(&mut service, |s| s.tick(Instant::now()));
            next_tick = Instant::now() + TICK;
        }
        unlocked.store(service.unlocked(), Ordering::Release);
        if let Some((reply, response)) = answer {
            let _ = reply.send(response);
        }
    }
}

/// None = it panicked. Whatever state that left things in, the vault is closed.
fn guarded<R>(service: &mut Service, f: impl FnOnce(&mut Service) -> R) -> Option<R> {
    let result = catch_unwind(AssertUnwindSafe(|| f(service)));
    if result.is_err() {
        service.lock();
    }
    result.ok()
}

fn crashed() -> Failure {
    let message = "something went wrong inside Ferrokey, so it locked itself; please try again".into();
    Failure { code: Code::Failed, message }
}

impl Handle {
    /// Answer one connection's requests until it ends. Blocks, so give each connection a thread.
    /// Reads and writes happen here, not on the service's thread, so a slow client only keeps itself waiting.
    /// `r` should be a `proto::Reader` and `w` unbuffered, as both would otherwise keep unwiped secrets.
    pub fn serve(&self, mut r: impl BufRead, mut w: impl Write, role: Role) {
        let Some(connection) = Connection::open(self, role) else { return };
        loop {
            let (id, body, last) = match read_line(&mut r, MAX_LINE) {
                Ok(Some(line)) => match serde_json::from_slice::<Envelope<Request>>(&line) {
                    Ok(request) => (request.id, connection.ask(request.body), false),
                    // Its own message could quote a password.
                    Err(_) => (0, invalid("this isn't a request Ferrokey understands"), false),
                },
                Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                    (0, invalid("the request is longer than 1 MiB"), true)
                }
                Ok(None) | Err(_) => return,
            };
            let Ok(line) = to_line(&Envelope { id, body }) else { return };
            if w.write_all(&line).and_then(|()| w.flush()).is_err() || last {
                return;
            }
        }
    }

    /// Doesn't wait: a request being answered is finished first.
    pub fn lock(&self) {
        let _ = self.to_service.send(Message::Lock);
    }

    /// Never waits, so the tray can ask while it draws.
    pub fn unlocked(&self) -> bool {
        self.unlocked.load(Ordering::Acquire)
    }
}

fn invalid(message: &str) -> Response {
    Err(Failure { code: Code::Invalid, message: message.into() })
}

/// Disconnects when dropped, however serving ended.
struct Connection<'a> {
    handle: &'a Handle,
    id: ClientId,
}

impl<'a> Connection<'a> {
    fn open(handle: &'a Handle, role: Role) -> Option<Self> {
        let (reply, answer) = mpsc::channel();
        handle.to_service.send(Message::Connect(role, reply)).ok()?;
        Some(Self { handle, id: answer.recv().ok()? })
    }

    fn ask(&self, req: Request) -> Response {
        let (reply, answer) = mpsc::channel();
        let _ = self.handle.to_service.send(Message::Ask(self.id, req, reply));
        answer.recv().unwrap_or_else(|_| Err(crashed()))
    }
}

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        let _ = self.handle.to_service.send(Message::Disconnect(self.id));
    }
}

#[cfg(test)]
mod tests {
    use ferrokey_core::vault::KdfParams;
    use tempfile::{TempDir, tempdir};
    use zeroize::Zeroizing;

    use super::*;
    use crate::config::Config;
    use crate::proto::Reply;
    use crate::store::Store;

    const PW: &str = "a long password";
    const FAST: KdfParams = KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 };

    fn running() -> (TempDir, Handle) {
        let dir = tempdir().unwrap();
        Store::create(&dir.path().join("vault.fkv"), PW, FAST).unwrap();
        let s = Service::with_kdf(dir.path().into(), Config::default(), FAST);
        (dir, spawn(s))
    }

    fn unlock(h: &Handle) -> Response {
        ask(h, Request::Unlock { password: Zeroizing::new(PW.into()) })
    }

    fn ask(h: &Handle, req: Request) -> Response {
        Connection::open(h, Role::Window).unwrap().ask(req)
    }

    /// Run `f` on the service's thread and return what it says.
    fn with<R: Send + 'static>(h: &Handle, f: impl FnOnce(&mut Service) -> R + Send + 'static) -> R {
        let (reply, answer) = mpsc::channel();
        h.to_service.send(Message::With(Box::new(move |s| reply.send(f(s)).unwrap()))).unwrap();
        answer.recv().unwrap()
    }

    fn is_locked(h: &Handle) -> bool {
        match ask(h, Request::Status).unwrap() {
            Reply::Status { locked, exists: true, .. } => locked,
            r => panic!("{r:?}"),
        }
    }

    #[test]
    fn a_panic_locks_and_keeps_serving() {
        let (_dir, h) = running();
        let cli = Connection::open(&h, Role::Cli).unwrap();
        let sign_in = || {
            unlock(&h).unwrap();
            cli.ask(Request::Auth { password: Zeroizing::new(PW.into()) }).unwrap();
        };
        let list = || Request::List { query: String::new() };
        let cli_is_out = || matches!(cli.ask(list()), Err(Failure { code: Code::NotAllowed, .. }));

        // While answering: the caller hears about it, and the next request is answered.
        sign_in();
        with(&h, |s| s.panic_in = Some("handle"));
        assert_eq!(ask(&h, list()).unwrap_err().code, Code::Failed);
        assert!(!h.unlocked() && is_locked(&h) && cli_is_out());

        // While a connection is closed.
        sign_in();
        with(&h, |s| s.panic_in = Some("disconnect"));
        drop(Connection::open(&h, Role::Window));
        assert!(is_locked(&h) && !h.unlocked() && cli_is_out());

        // While looking at the time.
        sign_in();
        with(&h, |s| s.panic_in = Some("tick"));
        let start = Instant::now();
        while h.unlocked() && start.elapsed() < Duration::from_secs(20) {
            thread::sleep(TICK / 20);
        }
        assert!(is_locked(&h) && cli_is_out());
        sign_in();
        ask(&h, list()).unwrap();
    }

    #[test]
    fn the_time_is_looked_at_while_requests_keep_coming() {
        let (_dir, h) = running();
        unlock(&h).unwrap();
        let queue = |f: Box<dyn FnOnce(&mut Service) + Send>| h.to_service.send(Message::With(f)).unwrap();
        let (go, wait) = mpsc::channel::<()>();
        let (reply, answer) = mpsc::channel();
        // The next one is waiting before the first is done, so there's no quiet moment in between.
        queue(Box::new(move |s| {
            wait.recv().unwrap();
            thread::sleep(TICK);
            s.panic_in = Some("tick");
        }));
        queue(Box::new(move |s| reply.send(s.unlocked()).unwrap()));
        go.send(()).unwrap();
        assert!(!answer.recv().unwrap(), "the tick, which locks here, came first");
    }

    struct Broken;

    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn every_connection_is_closed_in_the_end() {
        let (_dir, h) = running();
        let auth = to_line(&Envelope { id: 1, body: Request::Auth { password: Zeroizing::new(PW.into()) } }).unwrap();
        let open = |h: &Handle| with(h, |s| s.connections());
        // At the end, in the middle of a line, after a line that's too long, and when nobody takes the answer.
        h.serve(&auth[..], Vec::new(), Role::Cli);
        assert_eq!(open(&h), 0);
        h.serve(&[&auth[..], b"{\"id\""].concat()[..], Vec::new(), Role::Cli);
        assert_eq!(open(&h), 0);
        h.serve(&[&auth[..], &vec![b'x'; MAX_LINE + 1]].concat()[..], Vec::new(), Role::Cli);
        assert_eq!(open(&h), 0);
        h.serve(&auth.repeat(3)[..], Broken, Role::Cli);
        assert_eq!(open(&h), 0);
    }

    #[test]
    fn the_tray_never_waits_for_a_busy_service() {
        let (_dir, h) = running();
        unlock(&h).unwrap();
        let (go, wait) = mpsc::channel::<()>();
        h.to_service.send(Message::With(Box::new(move |_| wait.recv().unwrap()))).unwrap();
        assert!(h.unlocked());
        h.lock();
        assert!(h.unlocked(), "not until it's done");
        go.send(()).unwrap();
        assert!(is_locked(&h) && !h.unlocked());
    }

    #[test]
    fn the_service_ends_with_its_last_handle() {
        let (_dir, h) = running();
        let unlocked = Arc::downgrade(&h.unlocked);
        drop(h.clone());
        assert!(is_locked(&h));
        drop(h);
        // The thread holds the other reference.
        let start = Instant::now();
        while unlocked.strong_count() > 0 && start.elapsed() < Duration::from_secs(20) {
            thread::yield_now();
        }
        assert_eq!(unlocked.strong_count(), 0);
    }
}
