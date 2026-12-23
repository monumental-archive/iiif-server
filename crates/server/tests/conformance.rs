// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The official IIIF validators, both API versions, against the built
//! server.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

use core::net::{Ipv4Addr, SocketAddr};
use std::{io, net::TcpListener, process::Command};

use iiif_harness::{health, output, repository, validator};

/// The server binary built from this tree.
const SERVER: &str = env!("CARGO_BIN_EXE_iiif-server");

/// The validator's draws, fixed: the gate asks the same requests on every
/// run. The audit of the published image draws its own.
const SEED: u32 = 0;

/// A local address no one listens on.
///
/// # Errors
///
/// No port is free.
fn free_address() -> io::Result<SocketAddr> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()
}

#[test]
fn the_official_validators_find_only_the_expected_failures() {
    let address = free_address().expect("a free port");
    let mut server = Command::new(SERVER)
        .arg("serve")
        .arg(repository("tests/fixtures"))
        .args(["--bind", &address.to_string()])
        .spawn()
        .expect("the built server starts");
    let mut probe = Command::new(SERVER);
    probe.args(["healthcheck", &address.to_string()]);
    let validated = health::wait(&output, &mut probe, health::LIMIT)
        .and_then(|()| validator::run(&output, address, Some(SEED)));
    server.kill().expect("the server is stopped");
    server.wait().expect("the server has ended");

    let departures: Vec<String> = validated
        .expect("both suites run to their end")
        .into_iter()
        .filter(|report| !report.departures.is_empty())
        .map(|report| {
            format!(
                "IIIF Image API {}: {}\n{}",
                report.version,
                report.departures.join("; "),
                report.log
            )
        })
        .collect();
    assert!(departures.is_empty(), "{}", departures.join("\n"));
}
