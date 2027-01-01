// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The official IIIF validators against the built server: a test for each
//! API version and compliance level, and for the optional features. Each is
//! run by the task of `mise-tasks/test/` named for it, and by no other.

#[path = "support/official.rs"]
mod official;

use iiif_harness::validator::{Level, Version};

use crate::official::{assert_passed, validated};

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
