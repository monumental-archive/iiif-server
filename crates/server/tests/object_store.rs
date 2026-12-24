// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The built server serving masters from an S3 endpoint: the endpoint and
//! the credentials it is started with, and an object's way to the decoder.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

#[path = "../../sources/tests/support/s3_endpoint.rs"]
pub mod s3_endpoint;
#[path = "support/server.rs"]
pub mod server;

use core::{error::Error, net::SocketAddr};
use std::{collections::HashMap, fs};

use bytes::Bytes;
use http_body_util::{BodyExt as _, Empty};
use hyper::{Request, StatusCode, client::conn::http1, header::HOST};
use hyper_util::rt::TokioIo;
use iiif_harness::{
    health,
    local::{Server, spawn, start},
    output, repository,
};
use tokio::net::TcpStream;

use crate::{
    s3_endpoint::{ACCESS_KEY, Object, SECRET_KEY},
    server::serve,
};

/// Serve `objects` from the bucket `masters`, and the built server from
/// that bucket's `collection/`.
///
/// # Errors
///
/// The endpoint or the server does not start.
async fn object_server(objects: s3_endpoint::Objects) -> Result<Server, Box<dyn Error>> {
    let endpoint = s3_endpoint::start(objects).await?;
    let server = start(
        &output,
        &spawn,
        serve("s3://masters/collection")
            .args(["--endpoint", &format!("http://{endpoint}")])
            .env("AWS_ACCESS_KEY_ID", ACCESS_KEY)
            .env("AWS_SECRET_ACCESS_KEY", SECRET_KEY)
            .env("AWS_REGION", "us-east-1"),
        health::LIMIT,
    )?;
    Ok(server)
}

/// The status and body the server at `address` answers a `GET` of `path`
/// with.
///
/// # Errors
///
/// The server does not answer.
async fn get(address: SocketAddr, path: &str) -> Result<(StatusCode, Bytes), Box<dyn Error>> {
    let stream = TcpStream::connect(address).await?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(connection);
    let request = Request::get(path)
        .header(HOST, address.to_string())
        .body(Empty::<Bytes>::new())?;
    let response = sender.send_request(request).await?;
    let status = response.status();
    Ok((status, response.into_body().collect().await?.to_bytes()))
}

#[tokio::test]
async fn masters_in_a_bucket_are_served_as_local_ones_are() {
    let fixtures = repository("tests/fixtures");
    let object = |name| {
        let bytes = fs::read(fixtures.join(name)).expect("the fixture is committed");
        Object::new(bytes.into(), name, 1_000)
    };
    let bucket = object_server(HashMap::from([
        (
            ("masters", "collection/rgb_pyramid.jp2"),
            object("rgb_pyramid.jp2"),
        ),
        (
            ("masters", "collection/rgb_pyramid.tif"),
            object("rgb_pyramid.tif"),
        ),
    ]))
    .await
    .expect("the server starts on the bucket");
    let local = start(&output, &spawn, &mut serve(&fixtures), health::LIMIT)
        .expect("the server starts on the fixtures");
    for master in ["rgb_pyramid.jp2", "rgb_pyramid.tif"] {
        let path = format!("/iiif/3/{master}/300,200,256,256/max/0/default.png");
        let (status, body) = get(bucket.address(), &path).await.expect("an answer");
        assert_eq!(status, StatusCode::OK, "{path}: {body:?}");
        let expected = get(local.address(), &path).await.expect("an answer");
        // Not `assert_eq!`: a failure would print two whole images.
        assert!((status, body) == expected, "{path} differs");
    }
}

#[tokio::test]
async fn a_key_the_bucket_does_not_hold_is_a_404() {
    let bucket = object_server(HashMap::new())
        .await
        .expect("the server starts on the bucket");
    let (status, _) = get(bucket.address(), "/iiif/3/missing.tif/info.json")
        .await
        .expect("an answer");
    assert_eq!(status, StatusCode::NOT_FOUND);
}
