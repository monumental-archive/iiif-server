// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Runs the official IIIF validators against a running server.
//!
//! Two callers: the gate's conformance test, which starts the server
//! built from the tree, and the `validate-image` binary, which starts a
//! container image. Nothing here is shipped.

#![doc(test(attr(deny(warnings))))]

pub mod container;
pub mod health;
pub mod validator;

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// A path of this repository, from its root.
#[must_use]
#[inline]
pub fn repository(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

/// Run `command` to its end, whatever its exit status.
///
/// # Errors
///
/// The program cannot be started.
fn output(command: &mut Command) -> Result<Output, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    command.output().map_err(|err| format!("{program}: {err}"))
}

/// Run `command` and return the one value it prints.
///
/// # Errors
///
/// The program cannot be started, or it fails; its standard error is the
/// message.
fn value(command: &mut Command) -> Result<String, String> {
    let ran = output(command)?;
    if ran.status.success() {
        Ok(String::from_utf8_lossy(&ran.stdout).trim().to_owned())
    } else {
        Err(format!(
            "{} ended with {}: {}",
            command.get_program().to_string_lossy(),
            ran.status,
            String::from_utf8_lossy(&ran.stderr).trim()
        ))
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::missing_panics_doc,
        reason = "a test's panic is its failure signal"
    )]

    use super::*;

    #[test]
    fn a_value_is_the_output_without_its_line_end() {
        let printed = value(Command::new("echo").arg("a value")).expect("echo runs");
        assert_eq!(printed, "a value");
    }

    #[test]
    fn a_failing_command_reports_its_own_words() {
        let failure = value(Command::new("sh").args(["-c", "echo the reason >&2; exit 3"]))
            .expect_err("exit 3 is a failure");
        assert_eq!(failure, "sh ended with exit status: 3: the reason");
    }

    #[test]
    fn a_missing_program_is_named() {
        let failure =
            value(&mut Command::new("no-such-program")).expect_err("there is no such program");
        assert!(failure.starts_with("no-such-program: "), "{failure}");
    }
}
