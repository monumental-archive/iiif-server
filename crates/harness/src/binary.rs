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
    released, repository, value,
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
        "stops on SIGTERM with status 0".to_owned(),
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
            "SIGTERM: the server ended with {status}, expected exit status: 0"
        ))
    }
}

#[cfg(test)]
mod tests {
    use core::cell::RefCell;
    use std::process::Output;

    use super::*;
    use crate::{failed, line, output, printed};

    /// What `--version` prints of a server of this tree.
    const VERSION: &str = concat!("iiif-server ", env!("CARGO_PKG_VERSION"));

    /// A program that says where it listens, and ends well on SIGTERM.
    const ENDS_WELL: &str = "trap 'exit 0' TERM; echo 'listening on http://127.0.0.1:62252, x'; \
                             while :; do sleep 0.1; done";

    /// Check the stand-in whose `serve` is the shell program `serve`, and
    /// whose other commands that hold `changed` answer `answer`: what became
    /// of it, and what was run. The signal is really sent.
    fn checked(
        serve: &str,
        changed: &str,
        answer: &Output,
    ) -> (Result<Vec<String>, String>, Vec<String>) {
        let ran = RefCell::new(Vec::new());
        let done = check(
            &|command| {
                let asked = line(command);
                if asked.starts_with("kill ") {
                    ran.borrow_mut().push("kill".to_owned());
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
                local::spawn(Command::new("sh").args(["-c", serve]))
            },
            Path::new("staged"),
        );
        (done, ran.into_inner())
    }

    /// Why the stand-in is refused, as [`checked`].
    fn refusal(serve: &str, changed: &str, answer: &Output) -> String {
        checked(serve, changed, answer)
            .0
            .expect_err("the stand-in is refused")
    }

    #[test]
    fn every_check_is_made() {
        let (found, ran) = checked(ENDS_WELL, "--version", &printed(VERSION));
        assert_eq!(
            found,
            Ok(vec![
                VERSION.to_owned(),
                "derivative: 200 image/jpeg, 6587 bytes".to_owned(),
                "stops on SIGTERM with status 0".to_owned(),
            ])
        );
        let started = format!(
            "staged/iiif-server serve {} --bind 127.0.0.1:0",
            repository("tests/fixtures").display()
        );
        assert_eq!(
            ran,
            [
                "staged/iiif-server --version",
                &started,
                "curl --silent --show-error --fail --max-time 30 http://127.0.0.1:62252/healthz",
                "curl --silent --show-error --fail --max-time 30 \
                 http://127.0.0.1:62252/iiif/3/rgb_pyramid.tif/info.json",
                "curl --silent --show-error --fail --max-time 30 --output /dev/null --write-out \
                 %{http_code}:%{content_type}:%{size_download} \
                 http://127.0.0.1:62252/iiif/3/rgb_pyramid.tif/full/200,/0/default.jpg",
                "kill",
            ]
        );
    }

    #[test]
    fn a_binary_of_another_version_is_refused() {
        assert_eq!(
            refusal(ENDS_WELL, "--version", &printed("iiif-server 0.0.0\n")),
            format!("--version printed \"iiif-server 0.0.0\", expected {VERSION}")
        );
    }

    #[test]
    fn a_binary_that_does_not_start_is_refused_with_its_log() {
        assert_eq!(
            refusal("echo 'no such root'", "nothing", &printed("")),
            "staged/iiif-server: ended before it was listening: no such root"
        );
    }

    #[test]
    fn a_binary_that_does_not_answer_is_refused() {
        assert_eq!(
            refusal(
                ENDS_WELL,
                "/healthz",
                &failed("curl: (7) Failed to connect")
            ),
            "http://127.0.0.1:62252/healthz: curl ended with exit status: 1: curl: (7) Failed to \
             connect"
        );
    }

    #[test]
    fn a_binary_that_does_not_end_well_is_refused() {
        for (serve, status) in [
            (ENDS_WELL.replace("exit 0", "exit 3"), "exit status: 3"),
            (
                "echo 'listening on http://127.0.0.1:62252, x'; exec sleep 30".to_owned(),
                "signal: 15 (SIGTERM)",
            ),
        ] {
            assert_eq!(
                refusal(&serve, "nothing", &printed("")),
                format!("SIGTERM: the server ended with {status}, expected exit status: 0")
            );
        }
    }
}
