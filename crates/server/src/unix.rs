// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What the server is asked on Unix, and how.

use std::process::ExitCode;

use iiif_server::cli::Config;
use tokio::signal::unix::{SignalKind, signal};

use crate::{arrival, log_to_output};

/// Serve as `config` says until a signal stops the process, and return its
/// exit code.
pub(crate) fn run(config: &Config) -> ExitCode {
    log_to_output(config.log_format);
    crate::run(config, shutdown_signal, || ())
}

/// Registers the signals that ask the process to stop, on the runtime it is
/// called on, and returns what resolves when one arrives. One that arrives
/// before that is awaited is kept.
///
/// SIGTERM is what orchestrators
/// send, and it matters more than it looks: as PID 1 in a container a process
/// receives no default signal disposition, so an unhandled SIGTERM is ignored
/// outright and every `docker stop` becomes a ten-second wait ending in
/// SIGKILL.
fn shutdown_signal() -> impl Future<Output = ()> {
    let terminate = signal(SignalKind::terminate());
    let interrupt = signal(SignalKind::interrupt());
    async {
        tokio::select! {
            () = arrival("SIGTERM", terminate, async |mut sent| sent.recv().await) => {},
            () = arrival("SIGINT", interrupt, async |mut sent| sent.recv().await) => {},
        }
    }
}

#[cfg(test)]
mod tests {
    use core::time::Duration;
    use std::process::{self, Command};

    use iiif_harness::{health, output};
    use tokio::time::{sleep, timeout};

    use super::*;

    /// A signal nobody handles would end this process.
    #[tokio::test]
    async fn a_signal_sent_before_it_is_awaited_is_kept() {
        for name in ["TERM", "INT"] {
            let stop = shutdown_signal();
            let sent = output(Command::new("kill").args(["-s", name, &process::id().to_string()]))
                .expect("kill runs");
            assert!(sent.status.success(), "{sent:?}");
            // The system may deliver it a moment after `kill` has ended.
            sleep(Duration::from_millis(100)).await;
            timeout(health::LIMIT, stop).await.expect(name);
        }
    }
}
