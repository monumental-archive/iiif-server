// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What the audits of this tree's server share: the server they start, and
//! how they say what they found.

use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};

use crate::{
    Run, health,
    local::{self, Server, Spawn},
    repository, value,
};

/// What an audit measured, and what of it does not hold.
#[derive(Debug, PartialEq, Eq)]
pub struct Findings {
    /// What it measured, line by line.
    measured: Vec<String>,
    /// What does not hold, line by line: an audit without any passes.
    faults: Vec<String>,
}

impl Findings {
    /// The findings of an audit that measured `measured`, where `faults` do
    /// not hold.
    pub(crate) const fn new(measured: Vec<String>, faults: Vec<String>) -> Self {
        Self { measured, faults }
    }

    /// These, and then those of `other`: an audit of two parts passes where
    /// neither has a fault.
    #[cfg(feature = "vote")]
    pub(crate) fn and(mut self, other: Self) -> Self {
        self.measured.extend(other.measured);
        self.faults.extend(other.faults);
        self
    }
}

/// Build this tree's server as it is released, and return its path.
///
/// # Errors
///
/// It cannot be built.
pub(crate) fn build(run: Run<'_>) -> Result<PathBuf, String> {
    value(
        run,
        Command::new("cargo").args(["build", "--release", "--locked", "-p", "iiif-server"]),
    )?;
    Ok(repository("target/release/iiif-server"))
}

/// Build this tree's server, and start it with `options` on the fixtures.
///
/// # Errors
///
/// It cannot be built or started.
pub(crate) fn serve<P, O>(
    run: Run<'_>,
    spawn: Spawn<'_, P, O>,
    options: &[&str],
) -> Result<Server<P>, String>
where
    O: Read + Send + 'static,
{
    let server = build(run)?;
    local::start(
        spawn,
        Command::new(server)
            .arg("serve")
            .arg(repository("tests/fixtures"))
            .args(options),
        health::LIMIT,
    )
}

/// Say what an audit found, and whether it passed: what it measured on
/// `out` and at the end of the file `summary`, where there is one, and what
/// went wrong on `err`.
///
/// # Errors
///
/// One of them cannot be written.
#[inline]
pub fn report(
    found: Result<Findings, String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    summary: Option<&Path>,
) -> io::Result<bool> {
    let Findings { measured, faults } =
        found.unwrap_or_else(|failure| Findings::new(Vec::new(), vec![failure]));
    for line in &measured {
        writeln!(out, "{line}")?;
    }
    if let Some(path) = summary {
        let mut file = File::options().append(true).create(true).open(path)?;
        for line in &measured {
            writeln!(file, "- {line}")?;
        }
    }
    for fault in &faults {
        writeln!(err, "{fault}")?;
    }
    Ok(faults.is_empty())
}

#[cfg(test)]
mod tests {
    use core::cell::RefCell;
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::{failed, failure_of, line, printed};

    /// What `found` is reported as: whether it passed, and what is written
    /// to each stream.
    fn reported(found: Result<Findings, String>, summary: Option<&Path>) -> (bool, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let passed = report(found, &mut out, &mut err, summary).expect("the report is written");
        let text = |written| String::from_utf8(written).expect("text");
        (passed, text(out), text(err))
    }

    #[test]
    fn the_server_is_built_and_started_with_the_options() {
        let ran = RefCell::new(Vec::new());
        let server = serve(
            &|command| {
                ran.borrow_mut().push(line(command));
                Ok(printed(""))
            },
            &|command| {
                ran.borrow_mut().push(line(command));
                Ok(((), &b"listening on http://127.0.0.1:40001, serving x\n"[..]))
            },
            &["--workers", "3"],
        )
        .expect("the server starts");
        assert_eq!(server.address().port(), 40001);
        assert_eq!(
            ran.into_inner(),
            [
                "cargo build --release --locked -p iiif-server".to_owned(),
                format!(
                    "{} serve {} --workers 3 --bind 127.0.0.1:0",
                    repository("target/release/iiif-server").display(),
                    repository("tests/fixtures").display()
                ),
            ]
        );
    }

    #[test]
    fn a_server_that_cannot_be_built_is_not_started() {
        let refused = serve::<(), &[u8]>(
            &|_| Ok(failed("error: no such package")),
            &|_| Err("started".to_owned()),
            &[],
        )
        .map(|server| server.address());
        assert_eq!(refused, Err(failure_of("cargo", "error: no such package")));
    }

    #[test]
    fn what_was_measured_is_said_whatever_the_verdict_and_added_to_the_summary() {
        let scratch = TempDir::new().expect("a scratch directory");
        let summary = scratch.path().join("summary.md");
        fs::write(&summary, "before\n").expect("the summary is written");
        let measured = vec!["one".to_owned(), "two".to_owned()];
        let passing = Findings::new(measured.clone(), Vec::new());
        let failing = Findings::new(measured, vec!["two is too many".to_owned()]);
        assert_eq!(
            reported(Ok(passing), None),
            (true, "one\ntwo\n".to_owned(), String::new())
        );
        assert_eq!(
            reported(Ok(failing), Some(&summary)),
            (
                false,
                "one\ntwo\n".to_owned(),
                "two is too many\n".to_owned()
            )
        );
        assert_eq!(
            fs::read_to_string(&summary).expect("the summary is read"),
            "before\n- one\n- two\n"
        );
    }

    #[test]
    fn an_audit_that_could_not_measure_fails_in_its_own_words() {
        assert_eq!(
            reported(Err("no server".to_owned()), None),
            (false, String::new(), "no server\n".to_owned())
        );
    }
}
