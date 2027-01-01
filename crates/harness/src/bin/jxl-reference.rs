// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `jxl-reference`: whether this server decodes each case of the JPEG XL
//! conformance suite as near to the standard's own picture as the standard
//! asks. Those whose stream is not in this repository are held here to what
//! libvips reads of them too, as the gate holds the others. One that is not
//! within it is a failure.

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
    let cases = repository("vendor/jxl-conformance/testcases");
    let of_the_standard = suite::check(&output, &cases, &suite::UPSTREAM, fetched.path());
    let references = repository("tests/fixtures/jxl-conformance");
    let of_libvips = check(
        fetched.path(),
        suite::call,
        |served| suite::apart(&output, &cases, &references, served),
        &[],
    );
    let summary = env::var_os("GITHUB_STEP_SUMMARY");
    // Both are reported, whatever the first comes to.
    let passed = [of_the_standard, of_libvips]
        .into_iter()
        .map(|found| {
            report(
                found,
                &mut stdout,
                &mut stderr,
                summary.as_deref().map(Path::new),
            )
        })
        .collect::<io::Result<Vec<_>>>()?;
    Ok(if passed.contains(&false) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn main() -> ExitCode {
    audit().unwrap_or(ExitCode::FAILURE)
}
