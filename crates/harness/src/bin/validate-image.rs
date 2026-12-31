// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `validate-image <image-ref>`: the official IIIF validators against a
//! container image, with the validator's own random draws.

use std::{
    env,
    io::{self, Write as _},
    process::ExitCode,
};

use iiif_harness::{
    container, output, repository,
    validator::{self, Level, Version},
};

/// Validate the image the command line names, and report.
///
/// # Errors
///
/// The report cannot be written: whoever was reading it has gone.
fn validate() -> io::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let mut arguments = env::args().skip(1);
    let (Some(image), None) = (arguments.next(), arguments.next()) else {
        writeln!(stderr, "usage: validate-image <image-ref>")?;
        return Ok(ExitCode::FAILURE);
    };
    writeln!(stdout, "validating {image}")?;
    let reports = match container::serve(
        &output,
        &image,
        &[],
        &repository("tests/fixtures"),
        |server| {
            Version::ALL
                .into_iter()
                .map(|version| {
                    validator::run(&output, server.address, version, Level::Optional, None)
                })
                .collect::<Result<Vec<_>, _>>()
        },
    ) {
        Ok(reports) => reports,
        Err(failure) => {
            writeln!(stderr, "{image}: {failure}")?;
            return Ok(ExitCode::FAILURE);
        }
    };
    for report in &reports {
        writeln!(stdout, "IIIF Image API {}\n{}", report.version, report.log)?;
        for departure in &report.departures {
            writeln!(stdout, "IIIF Image API {}: {departure}", report.version)?;
        }
    }
    if reports.iter().all(|report| report.departures.is_empty()) {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}

fn main() -> ExitCode {
    validate().unwrap_or(ExitCode::FAILURE)
}
