// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! A run of the official IIIF validator against the server built from this
//! tree.

#[path = "server.rs"]
mod server;

use iiif_harness::{
    health,
    local::{spawn, start},
    output, repository,
    validator::{self, Level, Report, Version},
};

use self::server::serve;

/// The validator's draws, fixed: the gate asks the same requests on every
/// run. The audit of the published image draws its own.
const SEED: u32 = 0;

/// Run the tests of `version` up to `level` against a server of its own.
///
/// # Errors
///
/// The server does not start, or the validator does not run to its end.
pub(crate) fn validated(version: Version, level: Level) -> Result<Report, String> {
    let server = start(
        &spawn,
        &mut serve(repository("tests/fixtures")),
        health::LIMIT,
    )?;
    validator::run(&output, server.address(), version, level, Some(SEED))
}

/// Hold a run to its expected failures and no other.
pub(crate) fn assert_passed(report: &Report) {
    assert!(
        report.departures.is_empty(),
        "{}\n{}",
        report.departures.join("; "),
        report.log
    );
}
