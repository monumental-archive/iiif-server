// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `load-server`: this tree's server under more requests than it can answer. An
//! answer other than a 200, or a 503 that says when to come back, is a
//! failure, and so is a server that ends.

use std::{
    env,
    io::{self, Write as _},
    path::Path,
    process::ExitCode,
};

use iiif_harness::{audit, load, local, output};

/// Run the audit, and report.
///
/// # Errors
///
/// The report cannot be written.
fn check() -> io::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    if env::args().nth(1).is_some() {
        writeln!(stderr, "usage: load-server")?;
        return Ok(ExitCode::FAILURE);
    }
    let summary = env::var_os("GITHUB_STEP_SUMMARY");
    let passed = audit::report(
        load::check(&output, &local::spawn),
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
