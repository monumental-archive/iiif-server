// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `check-image <image-ref>`: what the release asserts about a built
//! container image, before it is published and on the published bytes.

use std::{
    env,
    io::{self, Write as _},
    process::ExitCode,
};

use iiif_harness::{image, output};

/// Check the image the command line names, and report.
///
/// # Errors
///
/// The report cannot be written: whoever was reading it has gone.
fn check() -> io::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let mut arguments = env::args().skip(1);
    let (Some(image), None) = (arguments.next(), arguments.next()) else {
        writeln!(stderr, "usage: check-image <image-ref>")?;
        return Ok(ExitCode::FAILURE);
    };
    writeln!(stdout, "checking {image}")?;
    match image::check(&output, &image) {
        Ok(findings) => {
            for finding in findings {
                writeln!(stdout, "{finding}")?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(failure) => {
            writeln!(stderr, "{image}: {failure}")?;
            Ok(ExitCode::FAILURE)
        }
    }
}

fn main() -> ExitCode {
    check().unwrap_or(ExitCode::FAILURE)
}
