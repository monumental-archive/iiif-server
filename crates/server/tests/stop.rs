// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! How the built server ends when it is asked to stop.

#[path = "support/server.rs"]
pub mod server;

use core::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use std::{
    io::{Read as _, Write as _},
    net::{TcpListener, TcpStream},
    thread,
};

use iiif_harness::{
    health,
    local::{spawn, start},
    output,
};

use crate::server::serve;

/// Wait until nothing listens at `address`: the server has been asked to
/// stop, and is finishing its requests.
fn wait_until_refused(address: SocketAddr) {
    while TcpStream::connect(address).is_ok() {
        thread::sleep(Duration::from_millis(20));
    }
}

/// The request waits for a store that answers only once the server has
/// stopped listening.
#[test]
fn a_server_asked_to_stop_answers_the_request_it_has() {
    let store = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
    let endpoint = store.local_addr().expect("it is bound");
    let server = start(
        &spawn,
        serve("s3://bucket")
            .args(["--endpoint", &format!("http://{endpoint}")])
            .env("AWS_ACCESS_KEY_ID", "key")
            .env("AWS_SECRET_ACCESS_KEY", "secret")
            .env("AWS_REGION", "us-east-1"),
        health::LIMIT,
    )
    .expect("the built server starts");
    let address = server.address();
    let mut client = TcpStream::connect(address).expect("the server listens");
    client
        .write_all(b"GET /iiif/3/a.tif/info.json HTTP/1.1\r\nHost: here\r\n\r\n")
        .expect("the request is sent");
    let (mut asked, _) = store.accept().expect("the server asks the store");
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
