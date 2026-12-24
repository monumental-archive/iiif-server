// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The official IIIF validators, both API versions, against the built
//! server.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

#[path = "support/server.rs"]
pub mod server;

use iiif_harness::{
    health,
    local::{spawn, start},
    output, repository, validator,
};

use crate::server::serve;

/// The validator's draws, fixed: the gate asks the same requests on every
/// run. The audit of the published image draws its own.
const SEED: u32 = 0;

#[test]
fn the_official_validators_find_only_the_expected_failures() {
    let server = start(
        &output,
        &spawn,
        &mut serve(repository("tests/fixtures")),
        health::LIMIT,
    )
    .expect("the built server starts");
    let validated = validator::run(&output, server.address(), Some(SEED));
    drop(server);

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
