// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `bmpsuite`, Jason Summers's test files of every kind of BMP, as
//! `iiif_harness::bmpsuite` reads what it says of each.

use std::io::{self, Write as _};

use iiif_harness::{audit::report, bmpsuite, output};

#[test]
fn bmpsuite_is_decoded_as_it_says() {
    let (mut said, mut faults) = (Vec::new(), Vec::new());
    let passed = report(bmpsuite::check(&output), &mut said, &mut faults, None)
        .expect("the report is written");
    io::stdout().write_all(&said).expect("the log takes it");
    assert!(passed, "{}", String::from_utf8_lossy(&faults));
    assert_eq!(
        String::from_utf8_lossy(&said).lines().last(),
        Some("67 sound served as judged, 18 broken refused, 5 sound refused as expected, 0 faults")
    );
}
