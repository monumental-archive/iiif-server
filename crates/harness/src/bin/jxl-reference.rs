// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `jxl-reference`: whether this server decodes each case of the JPEG XL
//! conformance suite as near to the standard's own picture as the standard
//! asks. Those whose stream is not in this repository are held here to what
//! libvips reads of them too, as the gate holds the others, and what is served of
//! one that holds a profile to that picture converted by it. One that is not
//! within it is a failure.

use std::{
    env,
    io::{self, Write as _},
    path::Path,
    process::ExitCode,
};

use iiif_harness::{audit, jxl_reference, output, repository};

/// Run the audit, and report.
///
/// # Errors
///
/// The report cannot be written.
fn check() -> io::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    if env::args().nth(1).is_some() {
        writeln!(stderr, "usage: jxl-reference")?;
        return Ok(ExitCode::FAILURE);
    }
    let summary = env::var_os("GITHUB_STEP_SUMMARY");
    let passed = audit::report(
        jxl_reference::audit(
            &output,
            &repository("vendor/jxl-conformance/testcases"),
            &repository("tests/fixtures/jxl-conformance"),
            &jxl_reference::UPSTREAM,
            &jxl_reference::ELSEWHERE,
        ),
        &mut stdout,
        &mut stderr,
        summary.as_deref().map(Path::new),
    )?;
    Ok(if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn main() -> ExitCode {
    check().unwrap_or(ExitCode::FAILURE)
}
