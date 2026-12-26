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

use core::{error::Error, net::SocketAddr, time::Duration};
use std::{collections::HashMap, fs, io, process::Command};

use bytes::Bytes;
use http_body_util::{BodyExt as _, Empty};
use hyper::{
    Request, Response, StatusCode,
    body::Incoming,
    client::conn::http1,
    header::{ETAG, HOST, HeaderValue, IF_NONE_MATCH},
};
use hyper_util::rt::TokioIo;
use iiif_harness::{
    health,
    local::{Server, spawn, start},
    repository,
};
use serde_json::Value;
use tokio::{
    net::TcpStream,
    time::{error::Elapsed, sleep, timeout},
};

use crate::{
    s3_endpoint::{ACCESS_KEY, Endpoint, Object, SECRET_KEY},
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
    beside_a_bucket(serve("s3://masters/collection"), &endpoint)
}

/// Run `command`, a server with a root in the bucket that `endpoint` holds.
///
/// # Errors
///
/// The server does not start.
fn beside_a_bucket(mut command: Command, endpoint: &Endpoint) -> Result<Server, Box<dyn Error>> {
    let server = start(
        &spawn,
        command
            .args(["--endpoint", &format!("http://{}", endpoint.address())])
            .env("AWS_ACCESS_KEY_ID", ACCESS_KEY)
            .env("AWS_SECRET_ACCESS_KEY", SECRET_KEY)
            .env("AWS_REGION", "us-east-1"),
        health::LIMIT,
    )?;
    Ok(server)
}

/// What the server at `address` answers a `GET` of `path` with, from a client
/// that holds the document `tag` names, if any.
///
/// # Errors
///
/// The server does not answer.
async fn answer(
    address: SocketAddr,
    path: &str,
    tag: Option<&HeaderValue>,
) -> Result<Response<Incoming>, Box<dyn Error>> {
    let stream = TcpStream::connect(address).await?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(connection);
    let mut request = Request::get(path).header(HOST, address.to_string());
    if let Some(held) = tag {
        request = request.header(IF_NONE_MATCH, held);
    }
    Ok(sender
        .send_request(request.body(Empty::<Bytes>::new())?)
        .await?)
}

/// The status and body the server at `address` answers a `GET` of `path`
/// with.
///
/// # Errors
///
/// As [`answer`].
async fn get(address: SocketAddr, path: &str) -> Result<(StatusCode, Bytes), Box<dyn Error>> {
    let response = answer(address, path, None).await?;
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
    let endpoint = s3_endpoint::start(objects)
        .await
        .expect("the endpoint starts");
    let server = beside_a_bucket(command, &endpoint).expect("the server starts on both roots");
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

/// A pyramidal TIFF of 1,272,754 bytes, by its name in the fixtures.
const PYRAMID: &str = "jpeg_tiff_ycbcr444.tif";
/// The key it has in the bucket.
const PYRAMID_KEY: &str = "collection/jpeg_tiff_ycbcr444.tif";
/// A JP2 of 428,669 bytes, which is read whole.
const JP2: &str = "jp2_lossy.jp2";

/// A fixture, as an object of the bucket.
///
/// # Errors
///
/// There is no such fixture.
fn fixture(name: &'static str) -> io::Result<Object> {
    let bytes = fs::read(repository("tests/fixtures").join(name))?;
    Ok(Object::new(bytes.into(), name, 1_000))
}

/// The endpoint that holds [`PYRAMID`] and [`JP2`], and the server of that
/// bucket, run with `flags`.
///
/// # Errors
///
/// The endpoint or the server does not start.
async fn counted(flags: &[&str]) -> Result<(Endpoint, Server), Box<dyn Error>> {
    let endpoint = s3_endpoint::start(HashMap::from([
        (("masters", PYRAMID_KEY), fixture(PYRAMID)?),
        (("masters", "collection/jp2_lossy.jp2"), fixture(JP2)?),
    ]))
    .await?;
    let mut command = serve("s3://masters/collection");
    command.args(flags);
    let server = beside_a_bucket(command, &endpoint)?;
    Ok((endpoint, server))
}

/// The request for the first tile of `master`.
fn tile_of(master: &str) -> String {
    format!("/iiif/3/{master}/0,0,256,256/max/0/default.png")
}

/// The status of the first tile of `master` at `address`.
///
/// # Errors
///
/// The server does not answer.
async fn tile_status(address: SocketAddr, master: &str) -> Result<StatusCode, String> {
    get(address, &tile_of(master))
        .await
        .map(|(status, _)| status)
        .map_err(|err| err.to_string())
}

/// Wait until `endpoint` has been sent a `GET`.
///
/// # Errors
///
/// None comes in time.
async fn first_get(endpoint: &Endpoint) -> Result<(), Elapsed> {
    timeout(health::LIMIT, async {
        while endpoint.most_waiting() == 0 {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
}

#[tokio::test]
async fn a_tile_from_a_bucket_fetches_the_blocks_it_reads() {
    let (endpoint, server) = counted(&[]).await.expect("the server starts");
    let tile = tile_status(server.address(), PYRAMID).await;
    assert_eq!(tile, Ok(StatusCode::OK));
    let (heads, gets, bytes) = endpoint.served();
    assert_eq!(heads, 1);
    assert!(gets > 0, "the tile came from nowhere");
    // Ten blocks, of a master of 1,272,754 bytes.
    assert!(bytes < 0xA_0000, "{bytes} bytes for one tile");
    let again = tile_status(server.address(), PYRAMID).await;
    assert_eq!((again, endpoint.served()), (Ok(StatusCode::OK), (1, 0, 0)));
}

#[tokio::test]
async fn with_no_cache_each_request_fetches_what_it_reads() {
    let (endpoint, server) = counted(&["--source-cache", "0"])
        .await
        .expect("the server starts");
    let tile = tile_status(server.address(), PYRAMID).await;
    let first = endpoint.served();
    assert_eq!(tile, Ok(StatusCode::OK));
    // The decoder reads a few bytes at a time, and no such read is a request.
    assert!((1..=10).contains(&first.1), "{first:?}");
    assert!(
        first.2 < 1_272_754,
        "{first:?}, more than all of the master"
    );
    let again = tile_status(server.address(), PYRAMID).await;
    assert_eq!((again, endpoint.served()), (Ok(StatusCode::OK), first));
}

#[tokio::test]
async fn a_jp2_is_fetched_whole_and_once() {
    let (endpoint, server) = counted(&[]).await.expect("the server starts");
    // Its first block, which says what it is, and then the rest.
    for served in [(1, 2, 428_669), (1, 0, 0)] {
        let tile = tile_status(server.address(), JP2).await;
        assert_eq!((tile, endpoint.served()), (Ok(StatusCode::OK), served));
    }
}

#[tokio::test]
async fn an_info_json_a_client_holds_costs_no_byte_of_the_master() {
    let (endpoint, server) = counted(&[]).await.expect("the server starts");
    let path = format!("/iiif/3/{PYRAMID}/info.json");
    let first = answer(server.address(), &path, None)
        .await
        .expect("an answer");
    assert_eq!(first.status(), StatusCode::OK);
    assert!(endpoint.served().1 > 0, "the document came from nowhere");
    let tag = first.headers().get(ETAG).expect("a tag");
    let again = answer(server.address(), &path, Some(tag))
        .await
        .expect("an answer");
    assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(endpoint.served(), (1, 0, 0));
}

#[tokio::test]
async fn the_pool_bounds_what_is_fetched_at_once() {
    let (endpoint, server) = counted(&["--workers", "1", "--queue-depth", "0"])
        .await
        .expect("the server starts");
    let address = server.address();
    let held = endpoint.hold().await;
    let first = tokio::spawn(tile_status(address, PYRAMID));
    first_get(&endpoint).await.expect("the master is read");
    let info = format!("/iiif/3/{PYRAMID}/info.json");
    let tile = tile_of(JP2);
    for path in [&tile, &info, &tile, &info, &tile, &info, &tile] {
        let (status, _) = get(address, path).await.expect("an answer");
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
    }
    // One `HEAD` for each of the eight, and the first one's `GET`.
    assert_eq!(endpoint.served(), (8, 1, 0));
    drop(held);
    assert_eq!(first.await.expect("the request ends"), Ok(StatusCode::OK));
    assert_eq!(endpoint.most_waiting(), 1);
}

#[tokio::test]
async fn a_master_replaced_during_a_request_is_never_mixed() {
    const OTHER: &str = "rgb_pyramid.tif";
    let (endpoint, server) = counted(&[]).await.expect("the server starts");
    let address = server.address();
    let held = endpoint.hold().await;
    let during = tokio::spawn(tile_status(address, PYRAMID));
    first_get(&endpoint).await.expect("the master is read");
    endpoint.replace(
        PYRAMID_KEY,
        fixture(OTHER).expect("the fixture is committed"),
    );
    drop(held);
    assert_eq!(
        during.await.expect("the request ends"),
        Ok(StatusCode::INTERNAL_SERVER_ERROR)
    );
    let local = start(
        &spawn,
        &mut serve(repository("tests/fixtures")),
        health::LIMIT,
    )
    .expect("the server starts on the fixtures");
    let after = get(address, &tile_of(PYRAMID)).await.expect("an answer");
    assert_eq!(after.0, StatusCode::OK);
    let expected = get(local.address(), &tile_of(OTHER))
        .await
        .expect("an answer");
    // Not `assert_eq!`: a failure would print two whole images.
    assert!(after == expected, "it is not the new master");
}
