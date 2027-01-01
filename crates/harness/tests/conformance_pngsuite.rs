// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `PngSuite`, Willem van Schaik's test files of every kind of PNG, which are
//! committed under `vendor/pngsuite/`.
//!
//! The name of a broken file starts with `x`. The suite has no reference
//! pictures, so libvips judges the samples of a sound one, as they are stored:
//! nearly every file has a `gAMA` chunk, which this server follows and libvips
//! does not read.

use std::{
    io::{self, Write as _},
    path::Path,
};

use iiif_core::codec::simple::stored_samples_of_a_png;
use iiif_harness::{
    audit::report,
    output, repository,
    suite::{Call, Served, check},
    vote::{Stop, samples_apart},
};

/// What `PngSuite` says of its file `name`.
fn call(name: &str) -> Option<Call> {
    if Path::new(name).extension()? != "png" {
        None
    } else if name.starts_with('x') {
        Some(Call::Broken)
    } else {
        Some(Call::Sound)
    }
}

/// How the stored samples of a sound file differ from libvips's.
fn judge(served: Served<'_>) -> Result<Option<String>, Stop> {
    let ours =
        stored_samples_of_a_png(served.bytes).map_err(|err| Stop::Broken(err.to_string()))?;
    samples_apart(&output, served.path, &ours)
}

#[test]
fn pngsuite_is_decoded_as_it_says() {
    // No sound file is refused, so the list of those that may be is empty.
    let found = check(&repository("vendor/pngsuite"), call, judge, &[]);
    let (mut said, mut faults) = (Vec::new(), Vec::new());
    let passed = report(found, &mut said, &mut faults, None).expect("the report is written");
    io::stdout().write_all(&said).expect("the log takes it");
    assert!(passed, "{}", String::from_utf8_lossy(&faults));
    assert_eq!(
        String::from_utf8_lossy(&said),
        "PINNED.toml: passed over: it is no picture of the suite\n\
         PngSuite.LICENSE: passed over: it is no picture of the suite\n\
         PngSuite.README: passed over: it is no picture of the suite\n\
         162 sound served as judged, 14 broken refused, 0 sound refused as expected, 0 faults\n"
    );
}
