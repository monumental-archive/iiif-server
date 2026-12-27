// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `scoreboard`: how long this tree's server takes for the requests of a
//! viewer, beside the other servers anyone can run. A table with a hole in
//! it is a failure; a row this server loses is not.

use std::{
    env,
    io::{self, Write as _},
    path::Path,
    process::ExitCode,
};

use iiif_harness::{audit, local, output, scoreboard};

/// Run the audit, and report.
///
/// # Errors
///
/// The report cannot be written.
fn check() -> io::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    if env::args().nth(1).is_some() {
        writeln!(stderr, "usage: scoreboard")?;
        return Ok(ExitCode::FAILURE);
    }
    let summary = env::var_os("GITHUB_STEP_SUMMARY");
    let passed = audit::report(
        scoreboard::check(&output, &local::spawn),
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
