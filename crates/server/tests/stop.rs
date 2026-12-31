// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! How the built server ends when it is asked to stop.

#[path = "support/server.rs"]
pub mod server;

use core::{
    error::Error,
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use std::{
    io::{self, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    thread,
};

use iiif_harness::{
    health,
    local::{Server, spawn, start},
    output, repository,
};

use crate::server::serve;

/// Wait until nothing listens at `address`: the server has been asked to
/// stop, and is finishing its requests.
fn wait_until_refused(address: SocketAddr) {
    while TcpStream::connect(address).is_ok() {
        thread::sleep(Duration::from_millis(20));
    }
}

/// A server that has read a request and cannot answer it: the request waits
/// for a store, which says nothing until a test has it speak.
struct Held {
    /// The server.
    server: Server,
    /// The client's end of the connection, its request sent.
    client: TcpStream,
    /// The store's end of the connection the server asks it on.
    asked: TcpStream,
}

impl Held {
    /// Start the built server with `flags`, and hold a request open in it.
    ///
    /// # Errors
    ///
    /// The server does not start, or a connection fails.
    fn start(flags: &[&str]) -> Result<Self, Box<dyn Error>> {
        let store = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let endpoint = store.local_addr()?;
        let server = start(
            &spawn,
            serve("s3://bucket")
                .args(["--endpoint", &format!("http://{endpoint}")])
                .args(flags)
                .env("AWS_ACCESS_KEY_ID", "key")
                .env("AWS_SECRET_ACCESS_KEY", "secret")
                .env("AWS_REGION", "us-east-1"),
            health::LIMIT,
        )?;
        let mut client = TcpStream::connect(server.address())?;
        client.write_all(b"GET /iiif/3/a.tif/info.json HTTP/1.1\r\nHost: here\r\n\r\n")?;
        let (asked, _) = store.accept()?;
        Ok(Self {
            server,
            client,
            asked,
        })
    }
}

/// The store answers only once the server has stopped listening.
#[test]
fn a_server_asked_to_stop_answers_the_request_it_has() {
    let Held {
        server,
        mut client,
        mut asked,
    } = Held::start(&[]).expect("a request is held");
    let address = server.address();
    let answering = thread::spawn(move || {
        // An answer before the question is read would reset the connection.
        let mut question = Vec::new();
        while !question.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            asked.read_exact(&mut byte)?;
            question.extend(byte);
        }
        wait_until_refused(address);
        // No such master, whichever way the server asks.
        asked.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
    });
    let status = server
        .stop(&output, health::LIMIT)
        .expect("the server ends");
    answering
        .join()
        .expect("the store does not panic")
        .expect("the store answers");
    let mut answer = String::new();
    client
        .read_to_string(&mut answer)
        .expect("the answer is whole");
    assert!(answer.starts_with("HTTP/1.1 404 "), "{answer}");
    assert!(answer.ends_with("unknown identifier\n"), "{answer}");
    assert!(status.success(), "{status}");
}

/// Less than the 8 seconds of a server that is not told how long to wait.
const AT_ONCE: Duration = Duration::from_secs(6);

/// The store never answers.
#[test]
fn a_server_asked_to_stop_waits_no_longer_than_it_is_told() {
    let Held {
        server,
        mut client,
        asked,
    } = Held::start(&["--drain-timeout", "0"]).expect("a request is held");
    let status = server.stop(&output, AT_ONCE).expect("the server ends");
    assert!(status.success(), "{status}");
    let mut answer = Vec::new();
    // Closed or reset, by the system's own rule: there is no answer.
    drop(client.read_to_end(&mut answer));
    assert_eq!(answer, b"");
    // Open until here: the store did not end the wait.
    drop(asked);
}

/// The answer to a `GET` of `path` at `address`, head and body.
///
/// # Errors
///
/// The connection fails.
fn answer_to(address: SocketAddr, path: &str) -> io::Result<String> {
    let mut client = TcpStream::connect(address)?;
    write!(
        client,
        "GET {path} HTTP/1.1\r\nHost: here\r\nConnection: close\r\n\r\n"
    )?;
    let mut answer = String::new();
    client.read_to_string(&mut answer)?;
    Ok(answer)
}

/// A worker's thread cannot be interrupted: the process ends without it. The
/// picture takes several times [`AT_ONCE`] to make.
#[test]
fn a_decode_that_runs_does_not_hold_the_server_past_its_wait() {
    let server = start(
        &spawn,
        serve(repository("tests/fixtures")).args([
            "--drain-timeout",
            "0",
            "--max-area",
            "67108864",
        ]),
        health::LIMIT,
    )
    .expect("the built server starts");
    let address = server.address();
    let mut client = TcpStream::connect(address).expect("the server listens");
    client
        .write_all(
            b"GET /iiif/3/rgb_plain.png/full/^5700,5700/45/default.gif HTTP/1.1\r\n\
            Host: here\r\n\r\n",
        )
        .expect("the request is sent");
    while !answer_to(address, "/metrics")
        .expect("the server answers beside a decode")
        .contains("\niiif_decode_in_flight 1\n")
    {
        thread::sleep(Duration::from_millis(20));
    }
    let status = server.stop(&output, AT_ONCE).expect("the server ends");
    assert!(status.success(), "{status}");
}
