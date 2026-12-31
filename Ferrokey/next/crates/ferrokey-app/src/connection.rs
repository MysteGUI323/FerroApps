//! Who may talk to the service over the pipe.

use std::fs::File;
use std::path::Path;

use ferrokey_os::pipe::same_program;
use ferrokey_service::proto::Reader;
use ferrokey_service::server::Handle;
use ferrokey_service::service::Role;

/// Answer `caller` until it hangs up, or drop it at once if it's none of Ferrokey's programs. `cli` is the command
/// line's program file.
pub fn answer(service: &Handle, conn: File, caller: &Path, cli: &Path) {
    let Some(role) = role(caller, cli) else { return };
    // Nothing else may buffer what passes here: only `Reader` wipes it.
    service.serve(Reader::new(&conn), &conn, role);
}

fn role(caller: &Path, cli: &Path) -> Option<Role> {
    same_program(caller, cli).then_some(Role::Cli)
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::io::{Read, Write};
    use std::path::PathBuf;

    use ferrokey_os::pipe;
    use ferrokey_service::config::Config;
    use ferrokey_service::proto::{Code, Envelope, Reply, Request, Response, read_line, to_line};
    use ferrokey_service::server;
    use ferrokey_service::service::Service;
    use tempfile::tempdir;

    use super::*;

    /// Connects this test program to a service that takes `cli` for the command line.
    fn call(cli: PathBuf) -> File {
        // Never touched: the service only looks at it when it's asked something.
        let dir = tempdir().unwrap();
        let service = server::spawn(Service::new(dir.path().into(), Config::default()));
        let name = format!("ferrokey-test-{}", uuid::Uuid::new_v4());
        pipe::listen(&name, move |conn, caller| answer(&service, conn, &caller, &cli)).unwrap();
        pipe::connect(&name, &env::current_exe().unwrap()).unwrap()
    }

    #[test]
    fn the_command_line_is_answered_as_one() {
        let conn = call(env::current_exe().unwrap());
        let mut answers = Reader::new(&conn);
        let mut ask = |body| {
            (&conn).write_all(&to_line(&Envelope { id: 7, body }).unwrap()).unwrap();
            let line = read_line(&mut answers, 10_000).unwrap().unwrap();
            let answer: Envelope<Response> = serde_json::from_slice(&line).unwrap();
            assert_eq!(answer.id, 7);
            answer.body
        };
        assert!(matches!(ask(Request::Status), Ok(Reply::Status { exists: false, locked: true, .. })));
        // Only a window may lock.
        assert_eq!(ask(Request::Lock).unwrap_err().code, Code::NotAllowed);
    }

    #[test]
    fn any_other_program_is_dropped_unheard() {
        let dir = tempdir().unwrap();
        let cli = dir.path().join("ferrokey.exe");
        for exists in [false, true] {
            if exists {
                std::fs::write(&cli, "").unwrap();
            }
            // It's closed before anything was asked.
            assert!(!matches!(call(cli.clone()).read(&mut [0]), Ok(1..)));
        }
    }

    #[test]
    fn only_the_program_beside_it_is_the_command_line() {
        let me = env::current_exe().unwrap();
        assert_eq!(role(&me, &me), Some(Role::Cli));
        let dir = tempdir().unwrap();
        let copy = dir.path().join(me.file_name().unwrap());
        std::fs::write(&copy, "").unwrap();
        assert_eq!(role(&copy, &me), None);
        assert_eq!(role(&dir.path().join("gone.exe"), &dir.path().join("gone.exe")), None);
    }
}
