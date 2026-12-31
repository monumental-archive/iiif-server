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
        crate::run(config, shutdown_signal, || ())
    })
}

/// Registers what asks the process to stop, on the runtime it is called on,
/// and returns what resolves when one arrives: Ctrl-C or Ctrl-Break, or
/// Windows, which closes the console or shuts down. One that arrives before
/// that is awaited is kept.
///
/// After either of the last two Windows ends the process itself, at a limit
/// of its own that is shorter than the drain's.
fn shutdown_signal() -> impl Future<Output = ()> {
    let interrupt = ctrl_c();
    let break_key = ctrl_break();
    let close = ctrl_close();
    let shutdown = ctrl_shutdown();
    async {
        tokio::select! {
            () = arrival("Ctrl-C", interrupt, async |mut sent| sent.recv().await) => {},
            () = arrival("Ctrl-Break", break_key, async |mut sent| sent.recv().await) => {},
            () = arrival("console close", close, async |mut sent| sent.recv().await) => {},
            () = arrival("shutdown", shutdown, async |mut sent| sent.recv().await) => {},
        }
    }
}
