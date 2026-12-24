// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `compare-speed`: this tree's image requests against the last
//! release's, both built and timed here. A case more than twice as slow is
//! a failure.

use std::{
    env,
    io::{self, Write as _},
    path::Path,
    process::ExitCode,
};

use iiif_harness::{
    output,
    speed::{self, Timing},
};
use tempfile::TempDir;

/// Compare with the release of this workspace's version, and report.
///
/// # Errors
///
/// There is no scratch directory, or the report cannot be written.
fn compare() -> io::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    if env::args().nth(1).is_some() {
        writeln!(stderr, "usage: compare-speed")?;
        return Ok(ExitCode::FAILURE);
    }
    let scratch = TempDir::new()?;
    let timings = match speed::compare(
        &output,
        &speed::start,
        env!("CARGO_PKG_VERSION"),
        scratch.path(),
    ) {
        Ok(timings) => timings,
        Err(failure) => {
            writeln!(stderr, "{failure}")?;
            return Ok(ExitCode::FAILURE);
        }
    };
    let summary = env::var_os("GITHUB_STEP_SUMMARY");
    speed::report(&timings, &mut stdout, summary.as_deref().map(Path::new))?;
    let findings: Vec<_> = timings.iter().filter_map(Timing::collapse).collect();
    for finding in &findings {
        writeln!(stderr, "{finding}")?;
    }
    if findings.is_empty() {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}

fn main() -> ExitCode {
    compare().unwrap_or(ExitCode::FAILURE)
}
