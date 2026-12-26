// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The built server serving masters from an object store: the endpoint and
//! the credentials it is started with, and an object's way to the decoder.

#[path = "../../sources/tests/support/emulators.rs"]
pub mod emulators;
#[path = "../../sources/tests/support/s3_endpoint.rs"]
pub mod s3_endpoint;
#[path = "support/server.rs"]
pub mod server;

use core::{error::Error, net::SocketAddr};
use std::{collections::HashMap, fs, process::Command};

use bytes::Bytes;
use http_body_util::{BodyExt as _, Empty};
use hyper::{Request, StatusCode, client::conn::http1, header::HOST};
use hyper_util::rt::TokioIo;
use iiif_harness::{
    health,
    local::{Server, spawn, start},
    repository,
};
use serde_json::Value;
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
/// As [`beside_a_bucket`].
async fn object_server(objects: s3_endpoint::Objects) -> Result<Server, Box<dyn Error>> {
    beside_a_bucket(serve("s3://masters/collection"), objects).await
}

/// Serve `objects` from the bucket `masters`, and run `command`, a server
/// with a root in that bucket.
///
/// # Errors
///
/// The endpoint or the server does not start.
async fn beside_a_bucket(
    mut command: Command,
    objects: s3_endpoint::Objects,
) -> Result<Server, Box<dyn Error>> {
    let endpoint = s3_endpoint::start(objects).await?;
    let server = start(
        &spawn,
        command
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

/// The status and the `info.json` that the server at `address` gives for
/// `master`, less the server's own address.
///
/// # Errors
///
/// The server does not answer, or not in text.
async fn info(address: SocketAddr, master: &str) -> Result<(StatusCode, String), Box<dyn Error>> {
    let (status, body) = get(address, &format!("/iiif/3/{master}/info.json")).await?;
    let text = str::from_utf8(&body)?;
    Ok((status, text.replace(&address.to_string(), "")))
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
    let local = start(&spawn, &mut serve(&fixtures), health::LIMIT)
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
async fn a_directory_and_a_bucket_are_served_side_by_side() {
    let fixtures = repository("tests/fixtures");
    let master = fs::read(fixtures.join("rgb_plain.png")).expect("the fixture is committed");
    let mut command = serve(format!("disk={}", fixtures.display()));
    command.arg("bucket=s3://masters/collection");
    let objects = HashMap::from([(
        ("masters", "collection/rgb_plain.png"),
        Object::new(master.into(), "rgb_plain.png", 1_000),
    )]);
    let server = beside_a_bucket(command, objects)
        .await
        .expect("the server starts on both roots");
    let image = |identifier: &str| format!("/iiif/3/{identifier}/full/max/0/default.png");
    let from_bucket = get(server.address(), &image("bucket%2Frgb_plain.png"))
        .await
        .expect("an answer");
    assert_eq!(from_bucket.0, StatusCode::OK);
    let from_disk = get(server.address(), &image("disk%2Frgb_plain.png"))
        .await
        .expect("an answer");
    // Not `assert_eq!`: a failure would print two whole images.
    assert!(from_bucket == from_disk, "the images differ");
    // On the disk and not in the bucket, so each name reaches its own root.
    for (identifier, status) in [
        ("disk%2Frgb_pyramid.tif", StatusCode::OK),
        ("bucket%2Frgb_pyramid.tif", StatusCode::NOT_FOUND),
    ] {
        let (answered, _) = get(server.address(), &format!("/iiif/3/{identifier}/info.json"))
            .await
            .expect("an answer");
        assert_eq!(answered, status, "{identifier}");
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

#[tokio::test]
async fn a_master_is_served_by_the_name_its_key_has() {
    let master =
        fs::read(repository("tests/fixtures/rgb_pyramid.tif")).expect("the fixture is committed");
    let bucket = object_server(HashMap::from([(
        ("masters", "collection/é [1].tif"),
        Object::new(master.into(), "master", 1_000),
    )]))
    .await
    .expect("the server starts on the bucket");
    let (status, body) = get(bucket.address(), "/iiif/3/%C3%A9%20%5B1%5D.tif/info.json")
        .await
        .expect("an answer");
    assert_eq!(status, StatusCode::OK, "{body:?}");
    let info: Value = serde_json::from_slice(&body).expect("the answer is JSON");
    assert_eq!(
        info.get("id").and_then(Value::as_str),
        Some(format!("http://{}/iiif/3/%C3%A9%20%5B1%5D.tif", bucket.address()).as_str())
    );
}

#[tokio::test]
async fn masters_in_another_store_are_served_as_local_ones_are() {
    const MASTER: &str = "rgb_pyramid.tif";
    let fixtures = repository("tests/fixtures");
    let master = fs::read(fixtures.join(MASTER)).expect("the fixture is committed");
    let objects = [("collection/rgb_pyramid.tif", master.into())];
    let gcs = emulators::gcs(&objects).expect("fake-gcs-server starts");
    let azure = emulators::azure(&objects).await.expect("Azurite starts");
    let local = start(&spawn, &mut serve(&fixtures), health::LIMIT)
        .expect("the server starts on the fixtures");
    for (root, emulator) in [
        ("gs://masters/collection", gcs),
        ("az://masters/collection", azure),
    ] {
        let server = start(
            &spawn,
            serve(root).envs(emulator.settings().iter().cloned()),
            health::LIMIT,
        )
        .expect("the server starts on the store");
        let image = format!("/iiif/3/{MASTER}/300,200,256,256/max/0/default.png");
        let (status, body) = get(server.address(), &image).await.expect("an answer");
        assert_eq!(status, StatusCode::OK, "{root}: {body:?}");
        let expected = get(local.address(), &image).await.expect("an answer");
        // Not `assert_eq!`: a failure would print two whole images.
        assert!((status, body) == expected, "{root}: the image differs");

        assert_eq!(
            info(server.address(), MASTER).await.expect("an answer"),
            info(local.address(), MASTER).await.expect("an answer"),
            "{root}"
        );
        let (missing, _) = get(server.address(), "/iiif/3/missing.tif/info.json")
            .await
            .expect("an answer");
        assert_eq!(missing, StatusCode::NOT_FOUND, "{root}");
    }
}
