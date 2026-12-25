// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! A server binary running on this machine, for as long as some work needs
//! it.

use core::net::SocketAddr;
use std::{
    io::{self, BufRead, BufReader, Read},
    process::{Child, ChildStdout, Command, Stdio},
    thread,
};

/// A server that answers, stopped when it is dropped.
#[derive(Debug)]
pub struct Server<P = Process> {
    /// Where it answers.
    address: SocketAddr,
    /// What stops it when dropped.
    _process: P,
}

impl<P> Server<P> {
    /// Where it answers.
    #[must_use]
    #[inline]
    pub const fn address(&self) -> SocketAddr {
        self.address
    }
}

/// A running program, killed and waited for when it is dropped.
#[derive(Debug)]
pub struct Process(Child);

impl Drop for Process {
    #[inline]
    fn drop(&mut self) {
        // Either fails only for a program that has already ended.
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

/// What starts a program, and yields it with its standard output: the
/// program runs until the first is dropped. [`spawn`], or a test's record
/// of it.
pub type Spawn<'spawn, P, O> = &'spawn dyn Fn(&mut Command) -> Result<(P, O), String>;

/// Start `command` and leave it running, its standard output piped.
///
/// # Errors
///
/// The program cannot be started.
#[inline]
pub fn spawn(command: &mut Command) -> Result<(Process, ChildStdout), String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let mut process = command
        .stdout(Stdio::piped())
        .spawn()
        .map(Process)
        .map_err(|err| format!("{program}: {err}"))?;
    let output = process
        .0
        .stdout
        .take()
        .ok_or("the standard output is not piped")?;
    Ok((process, output))
}

/// Start `command`, a server's `serve`, on a port the system picks, and
/// read from its log where it listens. The rest of its log goes to this
/// process's standard error.
///
/// # Errors
///
/// The server does not start, or its log does not say where it listens.
#[inline]
pub fn start<P, O>(spawn: Spawn<'_, P, O>, command: &mut Command) -> Result<Server<P>, String>
where
    O: Read + Send + 'static,
{
    // The line is of the level `info`, which the caller's own filter may
    // leave out.
    command
        .args(["--bind", "127.0.0.1:0"])
        .env("RUST_LOG", "info");
    let (process, output) = spawn(command)?;
    let mut log = BufReader::new(output);
    let address = listening(&mut log)
        .map_err(|failure| format!("{}: {failure}", command.get_program().to_string_lossy()))?;
    // A server whose log nobody reads stops at a full pipe.
    thread::spawn(move || io::copy(&mut log, &mut io::stderr()));
    Ok(Server {
        address,
        _process: process,
    })
}

/// Read `log` up to the start line, and return the address in it.
///
/// # Errors
///
/// The log ends before that line or cannot be read, or what the line holds
/// is not an address.
fn listening(log: &mut impl BufRead) -> Result<SocketAddr, String> {
    let mut before = Vec::new();
    for read in log.lines() {
        let line = read.map_err(|err| format!("its log: {err}"))?;
        if let Some((address, _)) = line
            .split_once("listening on http://")
            .and_then(|(_, stated)| stated.split_once(','))
        {
            return address.parse().map_err(|err| format!("{line}: {err}"));
        }
        before.push(line);
    }
    Err(format!(
        "ended before it was listening: {}",
        before.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::missing_panics_doc,
        reason = "a test's panic is its failure signal"
    )]

    use core::cell::Cell;
    use std::{ffi::OsStr, io::Write as _};

    use super::*;
    use crate::{line, output, value};

    /// A program that only records that it was stopped.
    struct Recorded<'stopped>(&'stopped Cell<bool>);

    impl Drop for Recorded<'_> {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    /// Start a server that writes `log`: where it answers, or why it does
    /// not, and whether it was stopped by then.
    fn started(log: &'static [u8]) -> (Result<SocketAddr, String>, bool) {
        let stopped = Cell::new(false);
        let server = start(
            &|_| Ok((Recorded(&stopped), log)),
            Command::new("iiif-server").arg("serve"),
        );
        let stopped_by_then = stopped.get();
        (server.map(|running| running.address()), stopped_by_then)
    }

    #[test]
    fn the_address_is_read_from_the_start_line() {
        let (address, stopped) = started(
            b"one line\nanother, line\n\
              listening on http://127.0.0.1:40123, serving x (8 workers, queue 64)\n",
        );
        assert_eq!(address, Ok(SocketAddr::from(([127, 0, 0, 1], 40123))));
        assert!(!stopped);
    }

    #[test]
    fn output_that_ends_before_the_line_is_the_error() {
        assert_eq!(
            started(b"one line\nbind 127.0.0.1:0: refused\n"),
            (
                Err("iiif-server: ended before it was listening: one line\n\
                     bind 127.0.0.1:0: refused"
                    .to_owned()),
                true
            )
        );
    }

    #[test]
    fn a_start_line_without_an_address_is_refused() {
        assert_eq!(
            started(b"listening on http://here, serving x\n"),
            (
                Err(
                    "iiif-server: listening on http://here, serving x: invalid socket address \
                     syntax"
                        .to_owned()
                ),
                true
            )
        );
    }

    #[test]
    fn a_log_that_cannot_be_read_is_refused() {
        assert_eq!(
            started(b"\xff\n"),
            (
                Err("iiif-server: its log: stream did not contain valid UTF-8".to_owned()),
                true
            )
        );
    }

    #[test]
    fn the_server_can_write_on_after_the_start_line() {
        let (log, mut written) = io::pipe().expect("a pipe");
        written
            .write_all(b"listening on http://127.0.0.1:40123, serving x\n")
            .expect("the start line is written");
        let spawned = Cell::new(Some(((), log)));
        let server = start(
            &|_| spawned.take().ok_or_else(|| "started twice".to_owned()),
            &mut Command::new("iiif-server"),
        );
        assert!(server.is_ok(), "{server:?}");
        // A pipe whose reader is gone refuses this.
        written.write_all(b"another line\n").expect("it is read");
    }

    /// The caller's own filter may leave the start line out.
    #[test]
    fn the_server_picks_its_port_and_logs_its_start() {
        let mut command = Command::new("iiif-server");
        command.arg("serve").env("RUST_LOG", "warn");
        let refused = start::<Process, &[u8]>(&|_| Err("not started".to_owned()), &mut command)
            .map(|server| server.address());
        assert_eq!(refused, Err("not started".to_owned()));
        assert_eq!(line(&command), "iiif-server serve --bind 127.0.0.1:0");
        assert_eq!(
            command.get_envs().collect::<Vec<_>>(),
            [(OsStr::new("RUST_LOG"), Some(OsStr::new("info")))]
        );
    }

    #[test]
    fn a_dropped_program_has_ended() {
        let (process, _) = spawn(Command::new("sleep").arg("30")).expect("sleep starts");
        let mut alive = Command::new("kill");
        alive.args(["-0", &process.0.id().to_string()]);
        value(&output, &mut alive).expect("the program runs until it is dropped");
        drop(process);
        value(&output, &mut alive).expect_err("the program has ended");
    }

    #[test]
    fn a_program_that_cannot_be_started_is_named() {
        let failure =
            spawn(&mut Command::new("no-such-server")).expect_err("there is no such program");
        assert!(failure.starts_with("no-such-server: "), "{failure}");
    }
}
