// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The official IIIF validators against the built server: a test for each
//! API version and compliance level, and for the optional features. Each is
//! run by the task of `mise-tasks/test/` named for it, and by no other.

#[path = "support/server.rs"]
pub mod server;

use iiif_harness::{
    health,
    local::{spawn, start},
    output, repository,
    validator::{self, Level, Report, Version},
};

use crate::server::serve;

/// The validator's draws, fixed: the gate asks the same requests on every
/// run. The audit of the published image draws its own.
const SEED: u32 = 0;

/// Run the tests of `version` up to `level` against a server of its own.
///
/// # Errors
///
/// The server does not start, or the validator does not run to its end.
fn validated(version: Version, level: Level) -> Result<Report, String> {
    let server = start(
        &spawn,
        &mut serve(repository("tests/fixtures")),
        health::LIMIT,
    )?;
    validator::run(&output, server.address(), version, level, Some(SEED))
}

/// Hold a run to its expected failures and no other.
fn assert_passed(report: &Report) {
    assert!(
        report.departures.is_empty(),
        "{}\n{}",
        report.departures.join("; "),
        report.log
    );
}

#[test]
fn iiif_3_level_0() {
    let report = validated(Version::Three, Level::Zero).expect("the validator runs to its end");
    assert_passed(&report);
}

#[test]
fn iiif_3_level_1() {
    let report = validated(Version::Three, Level::One).expect("the validator runs to its end");
    assert_passed(&report);
}

#[test]
fn iiif_3_level_2() {
    let report = validated(Version::Three, Level::Two).expect("the validator runs to its end");
    assert_passed(&report);
}

#[test]
fn iiif_3_optional() {
    let report = validated(Version::Three, Level::Optional).expect("the validator runs to its end");
    assert_passed(&report);
}

#[test]
fn iiif_2_level_0() {
    let report = validated(Version::Two, Level::Zero).expect("the validator runs to its end");
    assert_passed(&report);
}

#[test]
fn iiif_2_level_1() {
    let report = validated(Version::Two, Level::One).expect("the validator runs to its end");
    assert_passed(&report);
}

#[test]
fn iiif_2_level_2() {
    let report = validated(Version::Two, Level::Two).expect("the validator runs to its end");
    assert_passed(&report);
}

#[test]
fn iiif_2_optional() {
    let report = validated(Version::Two, Level::Optional).expect("the validator runs to its end");
    assert_passed(&report);
}
