// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What the server is asked on Windows, and how.

use std::process::ExitCode;

use iiif_server::cli::Config;
use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_shutdown};

use crate::{arrival, log_to_output, service};

/// Serve as `config` says, as a service where the Service Control Manager
/// started this process and as a console program anywhere else, and return
/// the process's exit code.
pub(crate) fn run(config: &Config) -> ExitCode {
    service::run(config).unwrap_or_else(|| {
        log_to_output(config.log_format);
        crate::run(config, shutdown_signal(), || ())
    })
}

/// Resolves when the process is asked to stop: by Ctrl-C or Ctrl-Break, or
/// by Windows, which closes the console or shuts down.
///
/// After either of the last two Windows ends the process itself, at a limit
/// of its own that is shorter than the drain's.
async fn shutdown_signal() {
    tokio::select! {
        () = arrival("Ctrl-C", ctrl_c(), async |mut sent| sent.recv().await) => {},
        () = arrival("Ctrl-Break", ctrl_break(), async |mut sent| sent.recv().await) => {},
        () = arrival("console close", ctrl_close(), async |mut sent| sent.recv().await) => {},
        () = arrival("shutdown", ctrl_shutdown(), async |mut sent| sent.recv().await) => {},
    }
}
