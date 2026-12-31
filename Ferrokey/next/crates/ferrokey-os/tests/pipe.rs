use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{env, thread};

use ferrokey_os::pipe::{connect, listen, same_program};
use windows::Win32::Foundation::{
    ERROR_CANT_OPEN_ANONYMOUS, GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, WIN32_ERROR,
};
use windows::Win32::Security::{RevertToSelf, TOKEN_QUERY};
use windows::Win32::System::Pipes::ImpersonateNamedPipeClient;
use windows::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

const LONG: Duration = Duration::from_secs(20);

fn random_name() -> String {
    format!("ferrokey-test-{}", uuid::Uuid::new_v4())
}

fn me() -> PathBuf {
    env::current_exe().unwrap()
}

fn join(name: &str) -> io::Result<File> {
    connect(name, &me())
}

fn echo(mut conn: File, _: PathBuf) {
    let mut line = String::new();
    BufReader::new(&conn).read_line(&mut line).unwrap();
    // The client may be gone already.
    let _ = conn.write_all(line.as_bytes());
}

fn says(conn: &mut File, line: &str) -> String {
    conn.write_all(line.as_bytes()).unwrap();
    let mut answer = String::new();
    BufReader::new(conn).read_line(&mut answer).unwrap();
    answer
}

/// Waits until something arrives or the other end closes.
fn is_closed(mut conn: File) -> bool {
    !matches!(conn.read(&mut [0]), Ok(1..))
}

fn is_inheritable(file: &File) -> bool {
    let mut flags = 0;
    unsafe { GetHandleInformation(HANDLE(file.as_raw_handle()), &mut flags) }.unwrap();
    flags & HANDLE_FLAG_INHERIT.0 != 0
}

/// Every connection waits until it's given its turn to end.
fn listen_and_hold(name: &str) -> (mpsc::Sender<()>, Receiver<()>) {
    let (let_go, turns) = mpsc::channel();
    let (tell, arrived) = mpsc::channel();
    let turns = Arc::new(Mutex::new(turns));
    listen(name, move |_conn, _| {
        tell.send(()).unwrap();
        let _ = turns.lock().unwrap().recv();
    })
    .unwrap();
    (let_go, arrived)
}

#[test]
fn talks_both_ways_and_names_the_caller() {
    let name = random_name();
    let (tell, told) = mpsc::channel();
    listen(&name, move |conn, exe| {
        tell.send((exe, is_inheritable(&conn))).unwrap();
        echo(conn, PathBuf::new());
    })
    .unwrap();
    let mut conn = join(&name).unwrap();
    assert_eq!(says(&mut conn, "pässwörd 🔑\n"), "pässwörd 🔑\n");
    let (exe, inheritable) = told.recv_timeout(LONG).unwrap();
    assert!(same_program(&exe, &me()), "{exe:?}");
    // A program started meanwhile must not get hold of either end.
    assert!(!inheritable && !is_inheritable(&conn));
}

#[test]
fn refuses_an_impostor_server() {
    let name = random_name();
    listen(&name, echo).unwrap();
    let other = PathBuf::from(env::var_os("WINDIR").unwrap()).join("explorer.exe");
    assert!(other.exists());
    assert_eq!(connect(&name, &other).unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert_eq!(connect(&name, &me().with_file_name("gone.exe")).unwrap_err().kind(), ErrorKind::PermissionDenied);
}

#[test]
fn nobody_listening_is_not_found() {
    assert_eq!(join(&random_name()).unwrap_err().kind(), ErrorKind::NotFound);
}

#[test]
fn name_can_only_be_taken_once() {
    let name = random_name();
    listen(&name, echo).unwrap();
    assert_eq!(listen(&name, echo).unwrap_err().kind(), ErrorKind::AlreadyExists);
    listen(&random_name(), echo).unwrap();
}

/// Some leave before the server has noticed them.
#[test]
fn clients_in_a_hurry_do_no_harm() {
    let name = random_name();
    listen(&name, echo).unwrap();
    let hurry = {
        let name = name.clone();
        thread::spawn(move || (0..300).for_each(|_| drop(join(&name).unwrap())))
    };
    while !hurry.is_finished() {
        assert_eq!(listen(&name, echo).unwrap_err().kind(), ErrorKind::AlreadyExists);
    }
    hurry.join().unwrap();
    assert_eq!(says(&mut join(&name).unwrap(), "still there\n"), "still there\n");
}

#[test]
fn a_slow_client_only_keeps_itself_waiting() {
    let name = random_name();
    listen(&name, echo).unwrap();
    let mut slow = join(&name).unwrap();
    for _ in 0..3 {
        assert_eq!(says(&mut join(&name).unwrap(), "quick\n"), "quick\n");
    }
    assert_eq!(says(&mut slow, "slow\n"), "slow\n");
}

#[test]
fn a_crash_in_one_connection_spares_the_others() {
    let name = random_name();
    listen(&name, |conn, exe| {
        let mut line = String::new();
        BufReader::new(&conn).read_line(&mut line).unwrap();
        assert_ne!(line, "crash\n", "on purpose");
        (&conn).write_all(line.as_bytes()).unwrap();
        drop(exe);
    })
    .unwrap();
    // More often than there are places, so a crash gives its place back.
    for _ in 0..40 {
        let mut conn = join(&name).unwrap();
        conn.write_all(b"crash\n").unwrap();
        assert!(is_closed(conn));
    }
    assert_eq!(says(&mut join(&name).unwrap(), "fine\n"), "fine\n");
}

#[test]
fn too_many_connections_are_closed_until_one_ends() {
    let name = random_name();
    let (let_go, arrived) = listen_and_hold(&name);
    let mut held: Vec<File> = (0..32).map(|_| join(&name).unwrap()).collect();
    for _ in 0..32 {
        arrived.recv_timeout(LONG).unwrap();
    }
    let extra = join(&name).unwrap();
    assert!(arrived.recv_timeout(Duration::from_millis(300)).is_err());
    assert!(is_closed(extra));

    let_go.send(()).unwrap();
    let start = Instant::now();
    loop {
        held.push(join(&name).unwrap());
        if arrived.recv_timeout(Duration::from_millis(100)).is_ok() {
            break;
        }
        assert!(start.elapsed() < LONG);
    }
}

/// The server learns nothing it could use to act as the caller.
#[test]
fn the_server_cannot_act_as_the_caller() {
    let name = random_name();
    let (tell, told) = mpsc::channel();
    listen(&name, move |mut conn, _| {
        // Windows allows it only after something was read.
        conn.read_exact(&mut [0]).unwrap();
        let mut token = HANDLE::default();
        let got = unsafe {
            ImpersonateNamedPipeClient(HANDLE(conn.as_raw_handle())).unwrap();
            let got = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut token);
            RevertToSelf().unwrap();
            got
        };
        tell.send(got.map_err(|e| WIN32_ERROR::from_error(&e))).unwrap();
    })
    .unwrap();
    let mut conn = join(&name).unwrap();
    conn.write_all(b"x").unwrap();
    assert_eq!(told.recv_timeout(LONG).unwrap(), Err(Some(ERROR_CANT_OPEN_ANONYMOUS)));
}

/// Windows reports a running program's real path, even when it was started through a folder link.
#[test]
fn same_program_through_a_folder_link() {
    let dir = tempfile::tempdir().unwrap();
    let [real, other, link] = ["real", "other", "link"].map(|d| dir.path().join(d));
    for d in [&real, &other] {
        fs::create_dir_all(d).unwrap();
        fs::write(d.join("app.exe"), "same bytes").unwrap();
    }
    let made = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&real).output().unwrap();
    assert!(made.status.success());

    assert!(same_program(&real.join("app.exe"), &link.join("app.exe")));
    assert!(same_program(&real.join("APP.EXE"), &real.join("app.exe")));
    // A copy somewhere else is not our program, and neither is a missing file.
    assert!(!same_program(&other.join("app.exe"), &link.join("app.exe")));
    assert!(!same_program(&real.join("gone.exe"), &real.join("gone.exe")));
    fs::remove_dir(&link).unwrap();
}
