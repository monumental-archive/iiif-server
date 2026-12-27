// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What the release asserts about a built binary: it is of this tree's
//! version, serves real pixels, and stops on SIGTERM with status 0.
//!
//! The release runs it on every platform it builds for, on that platform's
//! own hardware, before the binary is signed.

use core::time::Duration;
use std::{
    io::Read,
    path::Path,
    process::{Command, ExitStatus},
};

use crate::{
    Run, health,
    local::{self, Process, Spawn},
    platform, released, repository, value,
};

/// How long the server may take to end once it is asked to: what
/// `docker stop` allows before it kills.
const STOP_LIMIT: Duration = Duration::from_secs(10);

/// Check the server in the directory `binaries`, and return what was
/// found, a line for each check that has something to tell.
///
/// # Errors
///
/// The first check that does not hold, in words that name it.
#[inline]
pub fn check<O>(
    run: Run<'_>,
    spawn: Spawn<'_, Process, O>,
    binaries: &Path,
) -> Result<Vec<String>, String>
where
    O: Read + Send + 'static,
{
    let binary = binaries.join("iiif-server");
    let version = released::version(value(run, Command::new(&binary).arg("--version"))?)?;
    let server = local::start(
        spawn,
        Command::new(&binary)
            .arg("serve")
            .arg(repository("tests/fixtures")),
        health::LIMIT,
    )?;
    let derivative = released::answers(run, server.address())?;
    stopped(server.stop(run, STOP_LIMIT)?)?;
    Ok(vec![
        version,
        derivative,
        format!("stops on {} with status 0", platform::STOP),
    ])
}

/// Judge the status of a server that was asked to stop.
///
/// # Errors
///
/// It is not 0. A server that does not handle the signal is ended by it,
/// with the requests in flight unfinished.
fn stopped(status: ExitStatus) -> Result<(), String> {
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "{}: the server ended with {status}, expected {}",
            platform::STOP,
            ExitStatus::default()
        ))
    }
}

#[cfg(test)]
mod tests {
    use core::cell::RefCell;
    use std::process::Output;

    use super::*;
    use crate::{failed, failure_of, line, local::tests::stand_in, output, printed};

    /// What `--version` prints of a server of this tree.
    const VERSION: &str = concat!("iiif-server ", env!("CARGO_PKG_VERSION"));

    /// A server that ends well when it is asked to stop.
    fn ends_well() -> Command {
        stand_in(Some("process.exit(0)"))
    }

    /// Check the stand-in whose `serve` is the program `serve`, and whose
    /// other commands that hold `changed` answer `answer`: what became of it,
    /// and what was run. It is really asked to stop.
    fn checked(
        serve: Command,
        changed: &str,
        answer: &Output,
    ) -> (Result<Vec<String>, String>, Vec<String>) {
        let ran = RefCell::new(Vec::new());
        let serving = RefCell::new(serve);
        let stop = platform::stop(0);
        let done = check(
            &|command| {
                let asked = line(command);
                if command.get_program() == stop.get_program() {
                    ran.borrow_mut().push("stop".to_owned());
                    return output(command);
                }
                let answered = if asked.contains(changed) {
                    answer.clone()
                } else {
                    released::tests::passing(&asked).unwrap_or_else(|| printed(VERSION))
                };
                ran.borrow_mut().push(asked);
                Ok(answered)
            },
            &|command| {
                ran.borrow_mut().push(line(command));
                local::spawn(&mut serving.borrow_mut())
            },
            Path::new("staged"),
        );
        (done, ran.into_inner())
    }

    /// Why the stand-in is refused, as [`checked`].
    fn refusal(serve: Command, changed: &str, answer: &Output) -> String {
        checked(serve, changed, answer)
            .0
            .expect_err("the stand-in is refused")
    }

    #[test]
    fn every_check_is_made() {
        let (found, ran) = checked(ends_well(), "--version", &printed(VERSION));
        assert_eq!(
            found,
            Ok(vec![
                VERSION.to_owned(),
                "derivative: 200 image/jpeg, 6587 bytes".to_owned(),
                format!("stops on {} with status 0", platform::STOP),
            ])
        );
        let staged = Path::new("staged").join("iiif-server");
        let binary = staged.display();
        let started = format!(
            "{binary} serve {} --bind 127.0.0.1:0",
            repository("tests/fixtures").display()
        );
        assert_eq!(
            ran,
            [
                &format!("{binary} --version"),
                &started,
                "curl --silent --show-error --fail --max-time 30 http://127.0.0.1:62252/healthz",
                "curl --silent --show-error --fail --max-time 30 \
                 http://127.0.0.1:62252/iiif/3/rgb_pyramid.tif/info.json",
                &format!(
                    "curl --silent --show-error --fail --max-time 30 --output {} --write-out \
                     %{{http_code}}:%{{content_type}}:%{{size_download}} \
                     http://127.0.0.1:62252/iiif/3/rgb_pyramid.tif/full/200,/0/default.jpg",
                    platform::NOWHERE
                ),
                "stop",
            ]
        );
    }

    #[test]
    fn a_binary_of_another_version_is_refused() {
        assert_eq!(
            refusal(ends_well(), "--version", &printed("iiif-server 0.0.0\n")),
            format!("--version printed \"iiif-server 0.0.0\", expected {VERSION}")
        );
    }

    #[test]
    fn a_binary_that_does_not_start_is_refused_with_its_log() {
        let mut ends = Command::new("echo");
        ends.arg("no such root");
        assert_eq!(
            refusal(ends, "nothing", &printed("")),
            format!(
                "{}: ended before it was listening: no such root",
                Path::new("staged").join("iiif-server").display()
            )
        );
    }

    #[test]
    fn a_binary_that_does_not_answer_is_refused() {
        assert_eq!(
            refusal(
                ends_well(),
                "/healthz",
                &failed("curl: (7) Failed to connect")
            ),
            format!(
                "http://127.0.0.1:62252/healthz: {}",
                failure_of("curl", "curl: (7) Failed to connect")
            )
        );
    }

    #[test]
    fn a_binary_that_does_not_end_well_is_refused() {
        for (serve, status) in [
            (stand_in(Some("process.exit(3)")), platform::exit_status(3)),
            (stand_in(None), platform::ended_by_stop()),
        ] {
            assert_eq!(
                refusal(serve, "nothing", &printed("")),
                format!(
                    "{}: the server ended with {status}, expected {}",
                    platform::STOP,
                    ExitStatus::default()
                )
            );
        }
    }
}
