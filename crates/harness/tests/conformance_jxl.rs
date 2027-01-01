// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The conformance suite of JPEG XL, ISO/IEC 18181-3, whose streams are
//! committed under `vendor/jxl-conformance/` but for four.
//!
//! Every stream is sound. libvips judges the picture that is served of each, as
//! it does a JPEG XL of the vote, except where the standard's own reference
//! showed libvips to be the one further from it. `audit:conformance-jxl` holds
//! every stream to that reference, and fetches the four.

use std::io::{self, Write as _};

use iiif_harness::{
    audit::report,
    jxl_reference::{ELSEWHERE, SETTLED, apart_from_libvips, call},
    output, repository,
    suite::check,
};

#[test]
fn every_stream_of_the_jpeg_xl_suite_is_served() {
    let found = check(
        &repository("vendor/jxl-conformance"),
        call,
        |served| apart_from_libvips(&output, served),
        &[],
    );
    let (mut said, mut faults) = (Vec::new(), Vec::new());
    let passed = report(found, &mut said, &mut faults, None).expect("the report is written");
    for (name, why) in SETTLED {
        if ELSEWHERE.iter().all(|(elsewhere, _)| *elsewhere != name) {
            writeln!(said, "{name}: not held to libvips: {why}").expect("there is memory");
        }
    }
    io::stdout().write_all(&said).expect("the log takes it");
    assert!(passed, "{}", String::from_utf8_lossy(&faults));
    let wanted =
        "36 sound served as judged, 0 broken refused, 0 sound refused as expected, 0 faults";
    let log = String::from_utf8_lossy(&said);
    assert!(log.lines().any(|line| line == wanted), "{log}");
}
