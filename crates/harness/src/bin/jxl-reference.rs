// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `jxl-reference`: whether this server decodes each case of the JPEG XL
//! conformance suite as near to the standard's own picture as the standard
//! asks, and serves the picture of those whose stream is not in this repository
//! as libvips does. One it does not is a failure.

use std::{
    env,
    io::{self, Write as _},
    path::Path,
    process::ExitCode,
};

use iiif_harness::{audit::report, jxl_reference as suite, output, repository, suite::check};
use tempfile::TempDir;

/// Run the audit, and report.
///
/// # Errors
///
/// The report cannot be written.
fn audit() -> io::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    if env::args().nth(1).is_some() {
        writeln!(stderr, "usage: jxl-reference")?;
        return Ok(ExitCode::FAILURE);
    }
    let fetched = TempDir::new()?;
    if let Err(why) = suite::fetch_streams(&output, &suite::ELSEWHERE, fetched.path()) {
        writeln!(stderr, "{why}")?;
        return Ok(ExitCode::FAILURE);
    }
    let of_the_standard = suite::check(
        &output,
        &repository("vendor/jxl-conformance/testcases"),
        &suite::UPSTREAM,
        fetched.path(),
    );
    let of_libvips = check(
        fetched.path(),
        suite::call,
        |served| suite::apart_from_libvips(&output, served),
        &[],
    );
    let summary = env::var_os("GITHUB_STEP_SUMMARY");
    let mut code = ExitCode::SUCCESS;
    for found in [of_the_standard, of_libvips] {
        let to = summary.as_deref().map(Path::new);
        if !report(found, &mut stdout, &mut stderr, to)? {
            code = ExitCode::FAILURE;
        }
    }
    Ok(code)
}

fn main() -> ExitCode {
    audit().unwrap_or(ExitCode::FAILURE)
}
