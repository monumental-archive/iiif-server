// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! A server binary running on this machine, for as long as some work needs
//! it.

use core::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    time::Duration,
};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    process::{Child, ChildStdout, Command, ExitStatus, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    thread,
    time::Instant,
};

use crate::{Run, health, platform, value};

/// An address nothing listens at, which refuses a connection at once. Its
/// port is below those a system picks from, so no other program is given it.
pub const CLOSED: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 1));

/// A server that answers, stopped when it is dropped.
#[derive(Debug)]
pub struct Server<P = Process> {
    /// Where it answers.
    address: SocketAddr,
    /// What stops it when dropped.
    process: P,
}

impl<P> Server<P> {
    /// Where it answers.
    #[must_use = "this only reads the address: nothing is asked of the server"]
    #[inline]
    pub const fn address(&self) -> SocketAddr {
        self.address
    }

    /// What runs it.
    #[must_use = "this only lends the process, which goes on running"]
    #[inline]
    pub const fn process(&self) -> &P {
        &self.process
    }
}

impl Server {
    /// Ask the server to stop, with SIGTERM as an orchestrator does, or on
    /// Windows with Ctrl-Break, and return the status it ends with, up to
    /// `limit` later.
    ///
    /// # Errors
    ///
    /// The request cannot be sent, or the server still runs after `limit`; it
    /// is then killed.
    #[inline]
    pub fn stop(mut self, run: Run<'_>, limit: Duration) -> Result<ExitStatus, String> {
        let child = &mut self.process.0;
        value(run, &mut platform::stop(child.id()))?;
        health::until("stopped", limit, || {
            let ended = child.try_wait().map_err(|err| err.to_string())?;
            Ok(ended.ok_or_else(|| format!("{} did not end it", platform::STOP)))
        })
    }
}

/// A running program, killed and waited for when it is dropped, on Windows
/// with every program it started.
#[derive(Debug)]
pub struct Process(Child);

impl Process {
    /// What the system knows it by.
    #[must_use = "this only reads the number: the process is sent nothing"]
    #[inline]
    pub fn id(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for Process {
    #[inline]
    fn drop(&mut self) {
        // Either fails only for a program that has already ended.
        drop(platform::end(&mut self.0));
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
    let mut process = platform::start(command.stdout(Stdio::piped()))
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
/// wait up to `limit` until its log says where it listens. The rest of its
/// log goes to this process's standard error.
///
/// # Errors
///
/// The server does not start, or its log does not say within `limit` where
/// it listens.
#[inline]
pub fn start<P, O>(
    spawn: Spawn<'_, P, O>,
    command: &mut Command,
    limit: Duration,
) -> Result<Server<P>, String>
where
    O: Read + Send + 'static,
{
    // The line is of the level `info`, which the caller's own filter may
    // leave out.
    command
        .args(["--bind", "127.0.0.1:0"])
        .env("RUST_LOG", "info");
    let (process, output) = spawn(command)?;
    let address = announced(output, stated, limit)
        .map_err(|failure| format!("{}: {failure}", command.get_program().to_string_lossy()))?;
    Ok(Server { address, process })
}

/// What finds the address in the line of a log that says where its program
/// listens, and nothing in any other line.
pub type AddressIn = fn(&str) -> Option<&str>;

/// Wait up to `limit` for the line of `log` in which `address_in` finds an
/// address, and return the address. The rest of the log goes to this
/// process's standard error.
///
/// # Errors
///
/// The log ends or the time is up before that line, or the log cannot be
/// read, or what the line states is not an address.
#[inline]
pub fn announced<O>(log: O, address_in: AddressIn, limit: Duration) -> Result<SocketAddr, String>
where
    O: Read + Send + 'static,
{
    let (lines, read) = channel();
    // For as long as the program runs: one whose log nobody reads stops at
    // a full pipe.
    thread::spawn(move || pass_on(BufReader::new(log), address_in, lines, &mut io::stderr()));
    listening(&read, address_in, limit)
}

/// The address that `line` of a server's log states, where it is the start
/// line.
fn stated(line: &str) -> Option<&str> {
    let (_, after) = line.split_once("listening on http://")?;
    let (address, _) = after.split_once(',')?;
    Some(address)
}

/// Send the lines of `log` to `lines`, up to the one in which `address_in` finds
/// an address or one that cannot be read, and copy what follows to `rest`.
///
/// # Errors
///
/// What follows cannot be copied.
fn pass_on(
    mut log: impl BufRead,
    address_in: AddressIn,
    lines: Sender<io::Result<String>>,
    rest: &mut impl Write,
) -> io::Result<u64> {
    for read in log.by_ref().lines() {
        let last = read
            .as_ref()
            .map_or(true, |line| address_in(line).is_some());
        if lines.send(read).is_err() || last {
            break;
        }
    }
    drop(lines);
    io::copy(&mut log, rest)
}

/// As [`announced`], of a `log` whose lines are sent here.
///
/// # Errors
///
/// As [`announced`].
fn listening(
    log: &Receiver<io::Result<String>>,
    address_in: AddressIn,
    limit: Duration,
) -> Result<SocketAddr, String> {
    let started = Instant::now();
    let mut before = Vec::new();
    let failure = loop {
        match log.recv_timeout(limit.saturating_sub(started.elapsed())) {
            Ok(read) => {
                let line = read.map_err(|err| format!("its log: {err}"))?;
                if let Some(address) = address_in(&line) {
                    return address.parse().map_err(|err| format!("{line}: {err}"));
                }
                before.push(line);
            }
            Err(RecvTimeoutError::Disconnected) => {
                break "ended before it was listening".to_owned();
            }
            Err(RecvTimeoutError::Timeout) => {
                break format!("not listening after {} s", limit.as_secs_f32());
            }
        }
    };
    Err(format!("{failure}: {}", before.join("\n")))
}

#[cfg(test)]
pub(crate) mod tests {
    use core::cell::Cell;
    use std::ffi::OsStr;

    use super::*;
    use crate::{failed, failure_of, health::LIMIT, line, output};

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
            LIMIT,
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
            LIMIT,
        );
        assert!(server.is_ok(), "{server:?}");
        // A pipe whose reader is gone refuses this.
        written.write_all(b"another line\n").expect("it is read");
    }

    #[test]
    fn a_server_that_does_not_say_where_it_listens_is_stopped_at_the_limit() {
        let stopped = Cell::new(false);
        let (log, written) = io::pipe().expect("a pipe");
        let spawned = Cell::new(Some((Recorded(&stopped), log)));
        let failure = start(
            &|_| spawned.take().ok_or_else(|| "started twice".to_owned()),
            &mut Command::new("iiif-server"),
            Duration::ZERO,
        )
        .map(|server| server.address());
        assert_eq!(
            failure,
            Err("iiif-server: not listening after 0 s: ".to_owned())
        );
        assert!(stopped.get());
        // Open until here: the log did not end.
        drop(written);
    }

    #[test]
    fn the_lines_read_by_the_limit_are_in_the_error() {
        let (lines, log) = channel();
        for line in ["one line", "serving x on http://127.0.0.1:0"] {
            lines.send(Ok(line.to_owned())).expect("the log is open");
        }
        assert_eq!(
            listening(&log, stated, Duration::ZERO),
            Err("not listening after 0 s: one line\nserving x on http://127.0.0.1:0".to_owned())
        );
        drop(lines);
    }

    #[test]
    fn what_follows_the_start_line_is_copied() {
        let (lines, log) = channel();
        let start_line = "listening on http://127.0.0.1:40123, serving x";
        let written = format!("one line\n{start_line}\nanother\nthe last\n");
        let mut rest = Vec::new();
        pass_on(written.as_bytes(), stated, lines, &mut rest).expect("the rest is copied");
        let sent: Vec<_> = log.iter().map(|read| read.expect("a line")).collect();
        assert_eq!(sent, ["one line", start_line]);
        assert_eq!(rest, b"another\nthe last\n");
    }

    #[test]
    fn the_log_is_copied_when_nobody_waits_for_its_start_line() {
        let (lines, log) = channel();
        drop(log);
        let mut rest = Vec::new();
        pass_on(&b"one line\nanother\n"[..], stated, lines, &mut rest).expect("the rest is copied");
        assert_eq!(rest, b"another\n");
    }

    /// The caller's own filter may leave the start line out.
    #[test]
    fn the_server_picks_its_port_and_logs_its_start() {
        let mut command = Command::new("iiif-server");
        command.arg("serve").env("RUST_LOG", "warn");
        let refused =
            start::<Process, &[u8]>(&|_| Err("not started".to_owned()), &mut command, LIMIT)
                .map(|server| server.address());
        assert_eq!(refused, Err("not started".to_owned()));
        assert_eq!(line(&command), "iiif-server serve --bind 127.0.0.1:0");
        assert_eq!(
            command.get_envs().collect::<Vec<_>>(),
            [(OsStr::new("RUST_LOG"), Some(OsStr::new("info")))]
        );
    }

    /// A program that says where it listens as a server does, and runs what
    /// `asked` says when it is asked to stop, or ends as the system has it.
    /// A shell cannot do this: on Windows it ends by itself.
    pub(crate) fn stand_in(asked: Option<&str>) -> Command {
        let handler = asked.map_or_else(String::new, |then| {
            format!(
                "for (const name of ['SIGTERM', 'SIGBREAK']) process.on(name, () => {{ {then} }});"
            )
        });
        let mut node = Command::new("node");
        node.args([
            "-e",
            &format!(
                "{handler} console.log('listening on http://127.0.0.1:62252, x'); \
                 setInterval(() => {{}}, 1000);"
            ),
        ]);
        node
    }

    /// Start [`stand_in`].
    fn standing_in(asked: Option<&str>) -> Server {
        start(
            &|_| spawn(&mut stand_in(asked)),
            &mut Command::new("iiif-server"),
            LIMIT,
        )
        .expect("the stand-in says where it listens")
    }

    #[test]
    fn a_stopped_server_gives_the_status_it_ended_with() {
        let server = standing_in(Some("process.exit(3)"));
        let status = server.stop(&output, LIMIT).expect("it ends");
        assert_eq!(status.code(), Some(3_i32));
    }

    #[test]
    fn a_server_that_ignores_the_request_is_refused_at_the_limit() {
        let server = standing_in(Some(""));
        assert_eq!(
            server.stop(&output, Duration::ZERO),
            Err(format!(
                "not stopped after 0 s: {} did not end it",
                platform::STOP
            ))
        );
    }

    #[test]
    fn a_request_that_cannot_be_sent_is_the_error() {
        let server = standing_in(None);
        let program = platform::stop(0)
            .get_program()
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            server.stop(&|_| Ok(failed("no such process")), LIMIT),
            Err(failure_of(&program, "no such process"))
        );
    }

    /// Its output ends when it does, which by itself is after 30 s.
    #[test]
    fn a_dropped_program_has_ended() {
        let (mut process, mut written) =
            spawn(Command::new("sleep").arg("30")).expect("sleep starts");
        assert_eq!(process.0.try_wait().expect("it can be asked"), None);
        let started = Instant::now();
        drop(process);
        let mut rest = Vec::new();
        written.read_to_end(&mut rest).expect("its output ends");
        assert!(started.elapsed() < LIMIT, "{:?}", started.elapsed());
    }

    #[test]
    fn a_program_that_cannot_be_started_is_named() {
        let failure =
            spawn(&mut Command::new("no-such-server")).expect_err("there is no such program");
        assert!(failure.starts_with("no-such-server: "), "{failure}");
    }
}
