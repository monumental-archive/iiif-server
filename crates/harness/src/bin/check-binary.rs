// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `check-binary <directory> <target>`: what the release asserts about the
//! server it built for `target`, before it is signed.

use std::{
    env,
    io::{self, Write as _},
    path::Path,
    process::ExitCode,
};

use iiif_harness::{binary, local, output};

/// Check the binary the command line names, and report.
///
/// # Errors
///
/// The report cannot be written: whoever was reading it has gone.
fn check() -> io::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let mut arguments = env::args().skip(1);
    let (Some(binaries), Some(target), None) =
        (arguments.next(), arguments.next(), arguments.next())
    else {
        writeln!(stderr, "usage: check-binary <directory> <target>")?;
        return Ok(ExitCode::FAILURE);
    };
    writeln!(stdout, "checking {target} in {binaries}")?;
    match binary::check(&output, &local::spawn, Path::new(&binaries)) {
        Ok(findings) => {
            for finding in findings {
                writeln!(stdout, "{finding}")?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(failure) => {
            writeln!(stderr, "{target}: {failure}")?;
            Ok(ExitCode::FAILURE)
        }
    }
}

fn main() -> ExitCode {
    check().unwrap_or(ExitCode::FAILURE)
}
