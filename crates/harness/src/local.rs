// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! A server binary running on this machine, for as long as some work needs
//! it.

use core::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use std::{
    net::TcpListener,
    process::{Child, Command},
};

use crate::{Run, health};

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

/// What starts a program and leaves it running until the value returned is
/// dropped: [`spawn`], or a test's record of it.
pub type Spawn<'spawn, P> = &'spawn dyn Fn(&mut Command) -> Result<P, String>;

/// Start `command` and leave it running.
///
/// # Errors
///
/// The program cannot be started.
#[inline]
pub fn spawn(command: &mut Command) -> Result<Process, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    command
        .spawn()
        .map(Process)
        .map_err(|err| format!("{program}: {err}"))
}

/// Start `command`, a server's `serve`, on a free local port, and wait up
/// to `limit` until it is healthy by its own word.
///
/// # Errors
///
/// No port is free, or the server does not start or become healthy.
#[inline]
pub fn start<P>(
    run: Run<'_>,
    spawn: Spawn<'_, P>,
    command: &mut Command,
    limit: Duration,
) -> Result<Server<P>, String> {
    let address = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|listener| listener.local_addr())
        .map_err(|err| format!("a free port: {err}"))?;
    let bind = address.to_string();
    let process = spawn(command.args(["--bind", &bind]))?;
    let mut probe = Command::new(command.get_program());
    probe.args(["healthcheck", &bind]);
    health::wait(run, &mut probe, limit)
        .map_err(|failure| format!("{}: {failure}", command.get_program().to_string_lossy()))?;
    Ok(Server {
        address,
        _process: process,
    })
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::missing_panics_doc,
        reason = "a test's panic is its failure signal"
    )]

    use core::cell::Cell;

    use super::*;
    use crate::{failed, output, value};

    /// A program that only records that it was stopped.
    struct Recorded<'stopped>(&'stopped Cell<bool>);

    impl Drop for Recorded<'_> {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    #[test]
    fn a_server_that_never_becomes_healthy_is_stopped_and_named() {
        let stopped = Cell::new(false);
        let failure = start(
            &|_| Ok(failed("connection refused")),
            &|_| Ok(Recorded(&stopped)),
            Command::new("iiif-server").arg("serve"),
            Duration::ZERO,
        )
        .map(|server| server.address());
        assert_eq!(
            failure,
            Err("iiif-server: not healthy after 0 s: connection refused".to_owned())
        );
        assert!(stopped.get());
    }

    #[test]
    fn a_dropped_program_has_ended() {
        let process = spawn(Command::new("sleep").arg("30")).expect("sleep starts");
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
