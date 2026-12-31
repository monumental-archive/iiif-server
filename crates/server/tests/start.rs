// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What the built server writes when it starts, or refuses to.

#[path = "support/server.rs"]
pub mod server;

use core::cell::Cell;
use std::{
    fs,
    io::{BufRead as _, BufReader, Cursor, Read as _},
    process::{ChildStdout, Command},
};

use iiif_harness::{
    health,
    local::{Server, spawn, start},
    output, repository,
};

use serde_json::{Value, json};
use tempfile::TempDir;

use crate::server::serve;

/// Start the server `command` is: it, the first line of its log, and the
/// rest, which nobody else reads.
///
/// # Errors
///
/// As [`start`].
fn logged(command: &mut Command) -> Result<(Server, String, BufReader<ChildStdout>), String> {
    let read = Cell::new(None);
    let server = start(
        &|started| {
            let (process, piped) = spawn(started)?;
            let mut rest = BufReader::new(piped);
            let mut first = String::new();
            rest.read_line(&mut first).map_err(|err| err.to_string())?;
            read.set(Some((first.clone(), rest)));
            Ok((process, Cursor::new(first)))
        },
        command,
        health::LIMIT,
    )?;
    let (first, rest) = read.take().ok_or("it was not started")?;
    Ok((server, first, rest))
}

#[test]
fn the_start_line_names_the_port_the_server_got() {
    let mut command = serve(repository("tests/fixtures"));
    let server = start(&spawn, &mut command, health::LIMIT).expect("the built server starts");
    let address = server.address();
    assert_ne!(address.port(), 0);
    // `healthcheck` succeeds only when `/healthz` answers 200.
    let mut probe = Command::new(command.get_program());
    probe.args(["healthcheck", &address.to_string()]);
    let probed = output(&mut probe).expect("the built server runs");
    assert!(probed.status.success(), "{probed:?}");
}

#[test]
fn a_log_that_is_not_a_terminal_has_no_colour_codes() {
    // In the caller's environment it would hide the codes.
    let (_server, line, _rest) = logged(serve(repository("tests/fixtures")).env_remove("NO_COLOR"))
        .expect("the built server starts");
    assert!(line.contains("listening on http://"), "{line:?}");
    assert!(!line.contains('\x1b'), "{line:?}");
}

#[test]
fn a_server_told_json_logs_one_object_a_line() {
    let (server, mut log, mut rest) =
        logged(serve(repository("tests/fixtures")).args(["--log-format", "json"]))
            .expect("the built server starts");
    let status = server.stop(&output, health::LIMIT).expect("it ends");
    assert!(status.success(), "{status}");
    rest.read_to_string(&mut log).expect("its log is read");
    let mut messages = Vec::new();
    for line in log.lines() {
        let event: Value = serde_json::from_str(line).expect("the line is JSON");
        let text = |name| event.pointer(name).and_then(Value::as_str);
        let timestamp = text("/timestamp").expect("a timestamp");
        let message = text("/fields/message").expect("a message");
        assert_eq!(
            event,
            json!({
                "timestamp": timestamp,
                "level": "INFO",
                "fields": { "message": message },
                "target": "iiif_server",
            })
        );
        messages.push(message.to_owned());
    }
    let (first, others) = messages.split_first().expect("a line");
    assert!(first.starts_with("listening on http://"), "{first}");
    assert_eq!(
        others,
        [
            "shutdown signal received; draining in-flight requests",
            "drained cleanly"
        ]
    );

    let (_server, text, _rest) =
        logged(&mut serve(repository("tests/fixtures"))).expect("the built server starts");
    assert!(serde_json::from_str::<Value>(&text).is_err(), "{text}");
}

#[test]
fn a_named_root_that_does_not_open_stops_the_server_by_its_name() {
    let mut command = serve(format!("a={}", repository("tests/fixtures").display()));
    let absent = repository("tests/fixtures/absent");
    command.arg(format!("b={}", absent.display()));
    // In the caller's environment it could filter the message out.
    let refused = output(command.env_remove("RUST_LOG")).expect("the built server runs");
    assert!(!refused.status.success(), "{refused:?}");
    let log = String::from_utf8_lossy(&refused.stdout);
    let unopened = absent.canonicalize().expect_err("there is no such root");
    let cause = format!("b: source root {}: {unopened}", absent.display());
    assert!(log.contains(&cause), "{log}");
}

/// `a=b` is the directory, or `b` as a root named `a`.
#[test]
fn a_root_with_two_meanings_stops_the_server() {
    let scratch = TempDir::new().expect("a scratch directory");
    for directory in ["a=b", "b"] {
        fs::create_dir_all(scratch.path().join(directory)).expect("the directory is made");
    }
    let refused = output(serve("a=b").current_dir(scratch.path())).expect("the built server runs");
    assert!(!refused.status.success(), "{refused:?}");
    assert_eq!(
        String::from_utf8_lossy(&refused.stderr),
        "a=b is a path that exists, and also gives a root the name a: write ./a=b for the path\n"
    );
    start(
        &spawn,
        serve("./a=b").current_dir(scratch.path()),
        health::LIMIT,
    )
    .expect("the directory is served");
}

/// The root does not exist, so a server that read no variable would end too.
#[test]
fn the_built_server_reads_its_settings_from_the_environment() {
    let mut command = serve(repository("tests/fixtures/absent"));
    let refused = output(command.env("IIIF_SERVER_WORKERS", "0")).expect("the built server runs");
    assert!(!refused.status.success(), "{refused:?}");
    assert_eq!(
        String::from_utf8_lossy(&refused.stderr),
        "IIIF_SERVER_WORKERS must be at least 1\n"
    );
}
