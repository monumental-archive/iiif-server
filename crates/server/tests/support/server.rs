// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The server binary built from this tree.

use std::{ffi::OsStr, process::Command};

/// The command that serves `root`, for `iiif_harness::local::start` to
/// run.
pub(crate) fn serve(root: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_iiif-server"));
    command.arg("serve").arg(root);
    command
}
