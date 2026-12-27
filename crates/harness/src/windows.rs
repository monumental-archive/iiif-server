// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! How the harness makes a link, starts a program and asks it to stop, on
//! Windows.

use std::{
    io,
    os::windows::{
        fs::{symlink_dir, symlink_file},
        process::CommandExt as _,
    },
    path::Path,
    process::{Child, Command, Stdio},
};
#[cfg(test)]
use std::{os::windows::process::ExitStatusExt as _, process::ExitStatus};

/// What a program is asked to stop with.
pub(crate) const STOP: &str = "Ctrl-Break";

/// Where a program writes what nobody reads.
pub(crate) const NOWHERE: &str = "NUL";

/// The status of a program that ended with `code`.
#[cfg(test)]
pub(crate) fn exit_status(code: u8) -> ExitStatus {
    ExitStatus::from_raw(code.into())
}

/// The status of a program that [`stop`] itself ended:
/// `STATUS_CONTROL_C_EXIT`.
#[cfg(test)]
pub(crate) fn ended_by_stop() -> ExitStatus {
    ExitStatus::from_raw(0xc000_013a)
}

/// Starts a program in a process group of its own, which has its number:
/// `CREATE_NEW_PROCESS_GROUP`. An event for the group is for it alone.
const NEW_GROUP: u32 = 0x200;

/// As [`crate::link`]. Windows has a link to a directory and a link to a
/// file.
///
/// # Errors
///
/// The system's own.
pub(crate) fn link<T>(target: T, path: &Path) -> io::Result<()>
where
    T: AsRef<Path>,
{
    if path.with_file_name(target.as_ref()).is_dir() {
        symlink_dir(target, path)
    } else {
        symlink_file(target, path)
    }
}

/// Start `command`, so that [`stop`] can ask it to stop.
///
/// # Errors
///
/// The system's own.
pub(crate) fn start(command: &mut Command) -> io::Result<Child> {
    command.creation_flags(NEW_GROUP).spawn()
}

/// End `child` at once, and every program it started: a tool that mise or
/// npm installs is a script here, and the program is a child of its own.
/// `taskkill` finds them by who started them, so they go before `child` does.
///
/// # Errors
///
/// The system's own.
pub(crate) fn end(child: &mut Child) -> io::Result<()> {
    let ended = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if ended.is_ok_and(|status| status.success()) {
        Ok(())
    } else {
        child.kill()
    }
}

/// The command that prints how much memory the program `id` holds, in KiB:
/// none, where it has ended.
pub(crate) fn resident(id: u32) -> Command {
    let mut command = Command::new("powershell");
    command.args([
        "-NoProfile",
        "-Command",
        &format!("[long]((Get-Process -Id {id} -ErrorAction SilentlyContinue).WorkingSet64 / 1KB)"),
    ]);
    command
}

/// The command that asks the program `id` to stop. Windows has no program
/// that sends the event, 1 for Ctrl-Break, so PowerShell calls the system.
pub(crate) fn stop(id: u32) -> Command {
    let mut command = Command::new("powershell");
    command.args([
        "-NoProfile",
        "-Command",
        &format!(
            "$ErrorActionPreference = 'Stop'; \
             $console = Add-Type -PassThru -Namespace Harness -Name Console -MemberDefinition \
             '[DllImport(\"kernel32.dll\", SetLastError = true)] \
             public static extern bool GenerateConsoleCtrlEvent(uint e, uint group);'; \
             if (-not $console::GenerateConsoleCtrlEvent(1, {id})) {{ \
             throw [ComponentModel.Win32Exception]::new() }}"
        ),
    ]);
    command
}

#[cfg(test)]
mod tests {
    use std::{io::Read as _, process::Command, time::Instant};

    use crate::{health::LIMIT, local::spawn};

    /// `cmd` starts `ping`, which holds the output too, and by itself ends
    /// after 29 s.
    #[test]
    fn what_a_dropped_program_started_has_ended() {
        let (process, mut written) =
            spawn(Command::new("cmd").args(["/C", "ping -n 30 127.0.0.1"])).expect("cmd starts");
        let mut first = [0];
        written.read_exact(&mut first).expect("ping has started");
        let started = Instant::now();
        drop(process);
        let mut rest = Vec::new();
        written.read_to_end(&mut rest).expect("its output ends");
        assert!(started.elapsed() < LIMIT, "{:?}", started.elapsed());
    }
}
