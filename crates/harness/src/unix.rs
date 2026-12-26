// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! How the harness makes a link, starts a program and asks it to stop, on
//! Unix.

use std::{
    io,
    os::unix::fs::symlink,
    path::Path,
    process::{Child, Command},
};

/// What a program is asked to stop with.
pub(crate) const STOP: &str = "SIGTERM";

/// As [`crate::link`].
///
/// # Errors
///
/// The system's own.
pub(crate) fn link<T>(target: T, path: &Path) -> io::Result<()>
where
    T: AsRef<Path>,
{
    symlink(target, path)
}

/// Start `command`, so that [`stop`] can ask it to stop.
///
/// # Errors
///
/// The system's own.
pub(crate) fn start(command: &mut Command) -> io::Result<Child> {
    command.spawn()
}

/// The command that asks the program `id` to stop.
pub(crate) fn stop(id: u32) -> Command {
    let mut command = Command::new("kill");
    command.args(["-TERM", &id.to_string()]);
    command
}
