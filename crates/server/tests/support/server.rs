// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The server binary built from this tree, running for one test.

use core::net::{Ipv4Addr, SocketAddr};
use std::{
    ffi::OsStr,
    io,
    net::TcpListener,
    process::{Child, Command},
};

use iiif_harness::{health, output};

/// The server binary built from this tree.
const SERVER: &str = env!("CARGO_BIN_EXE_iiif-server");

/// A local address no one listens on.
///
/// # Errors
///
/// No port is free.
fn free_address() -> io::Result<SocketAddr> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()
}

/// The command that serves `root`, for [`Server::start`] to run.
pub(crate) fn serve(root: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(SERVER);
    command.arg("serve").arg(root);
    command
}

/// A running server, stopped when it is dropped.
pub(crate) struct Server {
    address: SocketAddr,
    process: Child,
}

impl Server {
    /// Run `command` on a free local port and wait until it is healthy.
    ///
    /// # Errors
    ///
    /// No port is free, or the server does not start or become healthy.
    pub(crate) fn start(command: &mut Command) -> Result<Self, String> {
        let address = free_address().map_err(|err| format!("a free port: {err}"))?;
        let process = command
            .args(["--bind", &address.to_string()])
            .spawn()
            .map_err(|err| format!("{SERVER}: {err}"))?;
        let server = Self { address, process };
        let mut probe = Command::new(SERVER);
        probe.args(["healthcheck", &address.to_string()]);
        health::wait(&output, &mut probe, health::LIMIT)?;
        Ok(server)
    }

    /// Where it answers.
    pub(crate) const fn address(&self) -> SocketAddr {
        self.address
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // Either fails only for a server that has already ended.
        drop(self.process.kill());
        drop(self.process.wait());
    }
}
