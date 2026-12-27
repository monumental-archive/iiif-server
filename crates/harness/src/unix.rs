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
#[cfg(test)]
use std::{os::unix::process::ExitStatusExt as _, process::ExitStatus};

/// What a program is asked to stop with.
pub(crate) const STOP: &str = "SIGTERM";

/// Where a program writes what nobody reads.
pub(crate) const NOWHERE: &str = "/dev/null";

/// The status of a program that ended with `code`.
#[cfg(test)]
pub(crate) fn exit_status(code: u8) -> ExitStatus {
    // The code is the second byte of the number.
    ExitStatus::from_raw(i32::from_be_bytes([0, 0, code, 0]))
}

/// The status of a program that [`stop`] itself ended.
#[cfg(test)]
pub(crate) fn ended_by_stop() -> ExitStatus {
    ExitStatus::from_raw(15)
}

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

/// End `child` at once.
///
/// # Errors
///
/// The system's own.
pub(crate) fn end(child: &mut Child) -> io::Result<()> {
    child.kill()
}

/// The command that prints how much memory the program `id` holds, in KiB:
/// none, where it has ended.
pub(crate) fn resident(id: u32) -> Command {
    let mut command = Command::new("ps");
    command.args(["-o", "rss=", "-p", &id.to_string()]);
    command
}

/// The command that asks the program `id` to stop.
pub(crate) fn stop(id: u32) -> Command {
    let mut command = Command::new("kill");
    command.args(["-TERM", &id.to_string()]);
    command
}
