// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Checks of a running server, of a built container image and of a built
//! binary.
//!
//! The official IIIF validators run against the server built from the
//! tree, in the gate, and against a container image, by the
//! `validate-image` binary. The `check-image` binary runs the release's
//! own checks on an image, and `check-binary` on a binary. The
//! `compare-formats` binary times this tree's server in one output format
//! against another, the `load-server` binary asks it for more than it can
//! answer, and the `scoreboard` binary times it beside other servers. The
//! `vote` binary, of the feature `vote`, holds what `iiif-core` decodes to
//! what other decoders make of the same masters, and the module `suite`, of
//! the same feature, holds it to what a suite of test files says of each. What
//! may not be committed of a suite has a binary that fetches it: the WebP
//! project's is `conformance-webp`, `bmpsuite` is that of one file of its suite,
//! and `jxl-reference` holds the JPEG XL to the standard's own pictures. The
//! server's tests start the server with [`local`], and the benchmark of
//! `iiif-core` times the [`cases`] of `speed.toml`.
//! Nothing here is shipped.

#![doc(test(attr(deny(warnings))))]

pub mod audit;
pub mod binary;
#[cfg(feature = "vote")]
pub mod bmpsuite;
pub mod cases;
pub mod container;
#[cfg(feature = "vote")]
pub mod fetched;
pub mod formats;
mod git;
pub mod health;
pub mod image;
#[cfg(feature = "vote")]
pub mod jxl_reference;
pub mod load;
pub mod local;
mod released;
mod reply;
pub mod scoreboard;
#[cfg(feature = "vote")]
pub mod suite;
#[cfg(unix)]
mod unix;
pub mod validator;
#[cfg(feature = "vote")]
pub mod vote;
#[cfg(feature = "vote")]
pub mod webp_suite;
#[cfg(windows)]
mod windows;

#[cfg(test)]
use std::process::ExitStatus;
use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, Output},
};

#[cfg(unix)]
use self::unix as platform;
#[cfg(windows)]
use self::windows as platform;

/// A path of this repository, from its root.
#[must_use = "this only joins the path: nothing is opened at it"]
#[inline]
pub fn repository(path: &str) -> PathBuf {
    let mut whole = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    whole.extend(["..", ".."]);
    whole.extend(path.split('/'));
    whole
}

/// Make `path` a symbolic link to `target`, which is read from the directory
/// that holds the link. Nothing need be there.
///
/// # Errors
///
/// The link cannot be made. Windows lets an administrator make one, and
/// anyone in its developer mode.
#[inline]
pub fn link<T>(target: T, path: &Path) -> io::Result<()>
where
    T: AsRef<Path>,
{
    platform::link(target, path)
}

/// What runs a command to its end: [`output`], or a test's recorded
/// answers.
pub type Run<'run> = &'run dyn Fn(&mut Command) -> Result<Output, String>;

/// Run `command` to its end, whatever its exit status.
///
/// # Errors
///
/// The program cannot be started.
#[inline]
pub fn output(command: &mut Command) -> Result<Output, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    command.output().map_err(|err| format!("{program}: {err}"))
}

/// Run `command` and return the bytes it prints.
///
/// # Errors
///
/// The program cannot be started, or it fails; its standard error is the
/// message.
fn bytes(run: Run<'_>, command: &mut Command) -> Result<Vec<u8>, String> {
    let ran = run(command)?;
    if ran.status.success() {
        Ok(ran.stdout)
    } else {
        Err(format!(
            "{} ended with {}: {}",
            command.get_program().to_string_lossy(),
            ran.status,
            String::from_utf8_lossy(&ran.stderr).trim()
        ))
    }
}

/// Run `command` and return the one value it prints.
///
/// # Errors
///
/// As [`bytes`].
fn value(run: Run<'_>, command: &mut Command) -> Result<String, String> {
    let printed = bytes(run, command)?;
    Ok(String::from_utf8_lossy(&printed).trim().to_owned())
}

/// What a command that ended well after printing `text` answers.
#[cfg(test)]
fn printed(text: &str) -> Output {
    Output {
        status: ExitStatus::default(),
        stdout: text.into(),
        stderr: Vec::new(),
    }
}

/// What a command that ended with exit status 1, saying `words`, answers.
#[cfg(test)]
fn failed(words: &str) -> Output {
    Output {
        status: platform::exit_status(1),
        stdout: Vec::new(),
        stderr: words.into(),
    }
}

/// What is said of `program` when it answers [`failed`] with `words`. The
/// system has its own way to write a status.
#[cfg(test)]
fn failure_of(program: &str, words: &str) -> String {
    format!("{program} ended with {}: {words}", failed("").status)
}

/// The words of `command`, as a shell shows them, for a test's recorded
/// answers to match on.
#[cfg(test)]
fn line(command: &Command) -> String {
    let mut words = command.get_program().to_string_lossy().into_owned();
    for argument in command.get_args() {
        words.push(' ');
        words.push_str(&argument.to_string_lossy());
    }
    words
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn a_path_starts_at_the_root_of_this_repository() {
        assert!(repository("Cargo.lock").is_file());
    }

    #[test]
    fn a_link_leads_to_what_is_beside_it() {
        let scratch = TempDir::new().expect("a scratch directory");
        let path = scratch.path().canonicalize().expect("it exists");
        fs::create_dir_all(path.join("directory")).expect("a directory");
        fs::write(path.join("file"), "").expect("a file");
        for target in ["directory", "file"] {
            let made = path.join(format!("to_{target}"));
            link(target, &made).expect("the link is made");
            assert_eq!(
                made.canonicalize().map_err(|err| err.kind()),
                Ok(path.join(target))
            );
        }
        let dangling = path.join("dangling");
        link("absent", &dangling).expect("the link is made");
        assert!(dangling.is_symlink() && !dangling.exists());
    }

    #[test]
    fn a_value_is_the_output_without_its_line_end() {
        let printed = value(&output, Command::new("echo").arg("a value")).expect("echo runs");
        assert_eq!(printed, "a value");
    }

    #[test]
    fn a_failing_command_reports_its_own_words() {
        let mut failing = Command::new("sh");
        failing.args(["-c", "echo the reason >&2; exit 3"]);
        let status = output(&mut failing).expect("sh runs").status;
        assert_eq!(status.code(), Some(3_i32));
        let failure = value(&output, &mut failing).expect_err("exit 3 is a failure");
        assert_eq!(failure, format!("sh ended with {status}: the reason"));
    }

    #[test]
    fn a_missing_program_is_named() {
        let failure = value(&output, &mut Command::new("no-such-program"))
            .expect_err("there is no such program");
        assert!(failure.starts_with("no-such-program: "), "{failure}");
    }
}
