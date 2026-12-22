// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `validate-image <image-ref>`: the official IIIF validators against a
//! container image, with the validator's own random draws.

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command-line tool: stdout is its report, stderr its diagnostics"
)]

use std::{env, process::ExitCode};

use iiif_harness::{container, repository, validator};

fn main() -> ExitCode {
    let mut arguments = env::args().skip(1);
    let (Some(image), None) = (arguments.next(), arguments.next()) else {
        eprintln!("usage: validate-image <image-ref>");
        return ExitCode::FAILURE;
    };
    println!("validating {image}");
    let reports = match container::serve(&image, &repository("tests/fixtures"), |server| {
        validator::run(server, None)
    }) {
        Ok(reports) => reports,
        Err(failure) => {
            eprintln!("{image}: {failure}");
            return ExitCode::FAILURE;
        }
    };
    for report in &reports {
        println!("IIIF Image API {}\n{}", report.version, report.log);
        for departure in &report.departures {
            println!("IIIF Image API {}: {departure}", report.version);
        }
    }
    if reports.iter().all(|report| report.departures.is_empty()) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
