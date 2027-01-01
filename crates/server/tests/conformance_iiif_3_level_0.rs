// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The official IIIF validator against the built server: Image API 3.0,
//! compliance level 0.

#[path = "support/official.rs"]
mod official;

use iiif_harness::validator::{Level, Version};

use crate::official::{assert_passed, validated};

#[test]
fn iiif_3_level_0() {
    let report = validated(Version::Three, Level::Zero).expect("the validator runs to its end");
    assert_passed(&report);
}
