// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `compare-formats`: how long one picture takes this tree's server in every output
//! format. One that takes more than four times as long as JPEG is a
//! failure.

use std::{
    env,
    io::{self, Write as _},
    path::Path,
    process::ExitCode,
};

use iiif_harness::{audit, formats, local, output};

/// Run the audit, and report.
///
/// # Errors
///
/// The report cannot be written.
fn check() -> io::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    if env::args().nth(1).is_some() {
        writeln!(stderr, "usage: compare-formats")?;
        return Ok(ExitCode::FAILURE);
    }
    let summary = env::var_os("GITHUB_STEP_SUMMARY");
    let passed = audit::report(
        formats::check(&output, &local::spawn),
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
