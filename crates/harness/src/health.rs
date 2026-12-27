// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Waiting for a server to become healthy, or whatever else it is to be.

use core::time::Duration;
use std::{process::Command, thread, time::Instant};

use crate::Run;

/// How long a server may take to answer its first probe.
pub const LIMIT: Duration = Duration::from_secs(20);

/// The pause between two probes.
const PAUSE: Duration = Duration::from_millis(100);

/// Run `probe` until it succeeds. The probe is the server's own
/// `healthcheck` command, which asks `/healthz`.
///
/// # Errors
///
/// The probe cannot be started, or it still fails after `limit`; the
/// message holds what it last said.
#[inline]
pub fn wait(run: Run<'_>, probe: &mut Command, limit: Duration) -> Result<(), String> {
    until("healthy", limit, || {
        let ran = run(probe)?;
        Ok(if ran.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&ran.stderr).trim().to_owned())
        })
    })
}

/// Ask `probe` until its answer is `Ok`, and return what that holds; any
/// other is what the server is instead of `state`.
///
/// # Errors
///
/// The probe cannot ask, or the server is still not `state` after `limit`;
/// the message holds the last answer.
pub(crate) fn until<T, P>(state: &str, limit: Duration, mut probe: P) -> Result<T, String>
where
    P: FnMut() -> Result<Result<T, String>, String>,
{
    let started = Instant::now();
    loop {
        let answer = match probe()? {
            Ok(reached) => return Ok(reached),
            Err(answer) => answer,
        };
        if started.elapsed() >= limit {
            return Err(format!(
                "not {state} after {} s: {answer}",
                limit.as_secs_f32()
            ));
        }
        thread::sleep(PAUSE);
    }
}

#[cfg(test)]
mod tests {
    use std::{env, fs, process};

    use super::*;
    use crate::output;

    /// The probe fails once and then succeeds: `mkdir` of a directory
    /// that exists is the success, so the first run makes the second pass.
    #[test]
    fn a_failing_probe_is_run_again() {
        let mark = env::temp_dir().join(format!("iiif-harness-health-{}", process::id()));
        let mut probe = Command::new("sh");
        probe
            .args(["-c", r#"test -d "$0" || { mkdir "$0"; exit 1; }"#])
            .arg(&mark);
        let waited = wait(&output, &mut probe, LIMIT);
        fs::remove_dir(&mark).expect("the first probe made the directory");
        waited.expect("the second probe succeeds");
    }

    #[test]
    fn the_last_words_of_a_probe_that_never_succeeds_are_reported() {
        let mut probe = Command::new("sh");
        probe.args(["-c", "echo connection refused >&2; exit 1"]);
        let failure =
            wait(&output, &mut probe, Duration::ZERO).expect_err("the probe always fails");
        assert_eq!(failure, "not healthy after 0 s: connection refused");
    }

    /// As Docker answers: `starting` until its own first probe passes.
    #[test]
    fn an_answer_is_awaited_until_it_is_healthy() {
        let mut answers = [Err("starting".to_owned()), Ok("c0")].into_iter();
        let waited = until("healthy", LIMIT, || {
            answers.next().ok_or_else(|| "asked again".to_owned())
        });
        assert_eq!(waited, Ok("c0"));
        assert_eq!(answers.next(), None);
    }

    #[test]
    fn a_probe_that_cannot_ask_ends_the_wait() {
        let waited = until::<(), _>("healthy", LIMIT, || Err("no such container".to_owned()));
        assert_eq!(waited, Err("no such container".to_owned()));
    }
}
