// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Waiting for a server that was just started.

use core::time::Duration;
use std::{process::Command, thread, time::Instant};

use crate::output;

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
pub fn wait(probe: &mut Command, limit: Duration) -> Result<(), String> {
    let started = Instant::now();
    loop {
        let ran = output(probe)?;
        if ran.status.success() {
            return Ok(());
        }
        if started.elapsed() >= limit {
            return Err(format!(
                "not healthy after {} s: {}",
                limit.as_secs_f32(),
                String::from_utf8_lossy(&ran.stderr).trim()
            ));
        }
        thread::sleep(PAUSE);
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::missing_panics_doc,
        reason = "a test's panic is its failure signal"
    )]

    use std::{env, fs, process};

    use super::*;

    /// The probe fails once and then succeeds: `mkdir` of a directory
    /// that exists is the success, so the first run makes the second pass.
    #[test]
    fn a_failing_probe_is_run_again() {
        let mark = env::temp_dir().join(format!("iiif-harness-health-{}", process::id()));
        let mut probe = Command::new("sh");
        probe
            .args(["-c", r#"test -d "$0" || { mkdir "$0"; exit 1; }"#])
            .arg(&mark);
        let waited = wait(&mut probe, LIMIT);
        fs::remove_dir(&mark).expect("the first probe made the directory");
        waited.expect("the second probe succeeds");
    }

    #[test]
    fn the_last_words_of_a_probe_that_never_succeeds_are_reported() {
        let mut probe = Command::new("sh");
        probe.args(["-c", "echo connection refused >&2; exit 1"]);
        let failure = wait(&mut probe, Duration::ZERO).expect_err("the probe always fails");
        assert_eq!(failure, "not healthy after 0 s: connection refused");
    }
}
