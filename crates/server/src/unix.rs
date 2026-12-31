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
    crate::run(config, shutdown_signal(), || ())
}

/// Resolves when the process is asked to stop.
///
/// SIGTERM is what orchestrators
/// send, and it matters more than it looks: as PID 1 in a container a process
/// receives no default signal disposition, so an unhandled SIGTERM is ignored
/// outright and every `docker stop` becomes a ten-second wait ending in
/// SIGKILL.
async fn shutdown_signal() {
    let terminate = signal(SignalKind::terminate());
    let interrupt = signal(SignalKind::interrupt());
    tokio::select! {
        () = arrival("SIGTERM", terminate, async |mut sent| sent.recv().await) => {},
        () = arrival("SIGINT", interrupt, async |mut sent| sent.recv().await) => {},
    }
}
