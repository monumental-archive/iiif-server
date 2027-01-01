// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `bmpsuite`: whether the file of bmpsuite that is not committed is decoded as
//! the suite says. It is read from the archive the suite is published in.

use std::{
    env,
    io::{self, Write as _},
    path::Path,
    process::ExitCode,
};

use iiif_harness::{audit, bmpsuite, output};

/// Run the audit, and report.
///
/// # Errors
///
/// The report cannot be written.
fn check() -> io::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    if env::args().nth(1).is_some() {
        writeln!(stderr, "usage: bmpsuite")?;
        return Ok(ExitCode::FAILURE);
    }
    let summary = env::var_os("GITHUB_STEP_SUMMARY");
    let passed = audit::report(
        bmpsuite::check_uncommitted(&output),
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
