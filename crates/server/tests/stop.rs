// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! How the built server ends when it is asked to stop, and when it ends a
//! connection by itself.

#[path = "support/server.rs"]
pub mod server;

use core::{
    error::Error,
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use std::{
    io::{self, Read, Write as _},
    net::{TcpListener, TcpStream},
    thread,
    time::Instant,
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

/// Read `stream` up to and with the first `end`.
///
/// # Errors
///
/// The stream fails, or ends before that.
fn read_through(stream: &mut impl Read, end: &[u8]) -> io::Result<Vec<u8>> {
    let mut read = Vec::new();
    while !read.ends_with(end) {
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        read.extend(byte);
    }
    Ok(read)
}

/// Answer what a server asked its store on `asked`: there is no such master,
/// whichever way it asks.
///
/// # Errors
///
/// The connection fails.
fn answer_no_such_master(mut asked: TcpStream) -> io::Result<()> {
    // An answer before the question is read would reset the connection.
    read_through(&mut asked, b"\r\n\r\n")?;
    asked.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
}

/// The store answers only once the server has stopped listening.
#[test]
fn a_server_asked_to_stop_answers_the_request_it_has() {
    let Held {
        server,
        mut client,
        asked,
    } = Held::start(&[]).expect("a request is held");
    let address = server.address();
    let answering = thread::spawn(move || {
        wait_until_refused(address);
        answer_no_such_master(asked)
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

/// How long a connection may be idle in the tests of `--idle-timeout`.
const IDLE: Duration = Duration::from_secs(1);

/// The flags that give a server that limit.
const IDLE_FLAGS: [&str; 2] = ["--idle-timeout", "1"];

/// Start the built server with [`IDLE_FLAGS`], and connect to it. A read of
/// the connection fails once nothing has come for [`health::LIMIT`].
///
/// # Errors
///
/// The server does not start, or the connection fails.
fn idle_limited() -> Result<(Server, TcpStream), Box<dyn Error>> {
    let server = start(
        &spawn,
        serve(repository("tests/fixtures")).args(IDLE_FLAGS),
        health::LIMIT,
    )?;
    let client = TcpStream::connect(server.address())?;
    client.set_read_timeout(Some(health::LIMIT))?;
    Ok((server, client))
}

/// Send `sent` to a server with [`IDLE_FLAGS`] and then nothing. Returns what
/// it answers before it closes the connection, and how long that takes from
/// before the connection is made.
///
/// # Errors
///
/// The server does not start, or does not close the connection.
fn silent_after(sent: &[u8]) -> Result<(Vec<u8>, Duration), Box<dyn Error>> {
    let started = Instant::now();
    let (_server, mut client) = idle_limited()?;
    client.write_all(sent)?;
    let mut answer = Vec::new();
    client.read_to_end(&mut answer)?;
    Ok((answer, started.elapsed()))
}

#[test]
fn a_request_that_does_not_finish_is_closed() {
    let (answer, elapsed) = silent_after(b"GET /healthz HTTP/1.1\r\nHost: here\r\n")
        .expect("the server closes the connection");
    assert_eq!(answer, b"");
    assert!(elapsed >= IDLE, "{elapsed:?}");
}

#[test]
fn a_connection_that_sends_nothing_is_closed() {
    let (answer, elapsed) = silent_after(b"").expect("the server closes the connection");
    assert_eq!(answer, b"");
    assert!(elapsed >= IDLE, "{elapsed:?}");
}

/// The limit runs anew for each request: the second ends past the limit from
/// the start of the connection.
#[test]
fn a_client_that_keeps_talking_is_served() {
    let (_server, mut client) = idle_limited().expect("the server is connected to");
    for request in ["the first", "the second"] {
        thread::sleep(IDLE.mul_f32(0.6));
        client
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: here\r\n\r\n")
            .expect("the request is sent");
        let answer = read_through(&mut client, b"\r\n\r\nok\n").expect("the server answers");
        assert!(
            answer.starts_with(b"HTTP/1.1 200 "),
            "{request}: {answer:?}"
        );
    }
}

/// The store answers only once the limit is long past.
#[test]
fn an_answer_that_takes_longer_than_the_limit_is_served() {
    let Held {
        server: _server,
        mut client,
        asked,
    } = Held::start(&IDLE_FLAGS).expect("a request is held");
    client
        .set_read_timeout(Some(health::LIMIT))
        .expect("it is not zero");
    thread::sleep(IDLE.saturating_mul(3));
    answer_no_such_master(asked).expect("the store answers");
    let mut answer = String::new();
    client
        .read_to_string(&mut answer)
        .expect("the answer is whole");
    assert!(answer.starts_with("HTTP/1.1 404 "), "{answer}");
    assert!(answer.ends_with("unknown identifier\n"), "{answer}");
}

/// Ask for the largest TIFF the default limits allow, 100 MB, which is more
/// than the system holds between a server and a client that does not read.
/// It has begun to arrive when this returns.
///
/// # Errors
///
/// The connection fails.
fn ask_for_the_largest(client: &mut TcpStream) -> io::Result<()> {
    client.write_all(
        b"GET /iiif/3/iiif_validator_reference.tif/square/^5792,5792/0/default.tif HTTP/1.1\r\n\
        Host: here\r\n\r\n",
    )?;
    client.peek(&mut [0]).map(drop)
}

/// How many bytes of its body `answer` holds, and how many its head declares.
fn body_lengths(answer: &[u8]) -> Option<(usize, usize)> {
    let blank = b"\r\n\r\n";
    let end = answer.windows(blank.len()).position(|part| part == blank)?;
    let (head, rest) = answer.split_at_checked(end)?;
    let declared = str::from_utf8(head)
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))?;
    Some((rest.strip_prefix(blank)?.len(), declared.parse().ok()?))
}

#[test]
fn an_answer_nobody_reads_is_closed() {
    let (_server, mut client) = idle_limited().expect("the server is connected to");
    ask_for_the_largest(&mut client).expect("the server answers");
    thread::sleep(IDLE.saturating_mul(3));
    let mut answer = Vec::new();
    client
        .read_to_end(&mut answer)
        .expect("the connection is at its end");
    let (held, declared) = body_lengths(&answer).expect("the head is whole");
    assert!(held < declared, "{held} of {declared}");
}

/// Each part is read well within the limit of the one before, and all of them
/// take longer than it.
#[test]
fn an_answer_read_slowly_and_steadily_arrives_whole() {
    /// The bytes of a part: about a twelfth of the answer.
    const PART: u64 = 8 * 1024 * 1024;
    let (_server, mut client) = idle_limited().expect("the server is connected to");
    ask_for_the_largest(&mut client).expect("the server answers");
    let started = Instant::now();
    let mut answer = Vec::new();
    while (&client)
        .take(PART)
        .read_to_end(&mut answer)
        .expect("the server goes on")
        > 0
    {
        thread::sleep(IDLE.mul_f32(0.25));
    }
    let elapsed = started.elapsed();
    assert!(elapsed > IDLE.saturating_mul(2), "{elapsed:?}");
    let (held, declared) = body_lengths(&answer).expect("the head is whole");
    assert_eq!(held, declared);
}
