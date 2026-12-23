// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The object-store backend, against an S3 endpoint served in this
//! process.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

#[path = "support/s3_endpoint.rs"]
pub mod s3_endpoint;

use core::{error::Error, net::SocketAddr};
use std::{collections::HashMap, io};

use bytes::Bytes;
use iiif_core::{ident::Identifier, source::SourceError};
use iiif_sources::{ObjectRoot, init_tls, parse_s3_url};
use object_store::{RetryConfig, aws::AmazonS3Builder};
use rustls::crypto::CryptoProvider;
use tokio::net::TcpListener;

use crate::s3_endpoint::{ACCESS_KEY, Object, SECRET_KEY};

/// Serve the `masters` bucket on a local port until the test ends.
///
/// # Errors
///
/// No local port can be bound.
async fn endpoint() -> io::Result<SocketAddr> {
    let object = |bytes, etag, modified| Object::new(Bytes::from_static(bytes), etag, modified);
    let objects = HashMap::from([
        (("masters", "top.tif"), object(b"at the root", "top", 1_000)),
        (
            ("masters", "collection/a.tif"),
            object(b"under a prefix", "a", 1_000),
        ),
        (
            ("masters", "collection/retagged.tif"),
            object(b"under a prefix", "b", 1_000),
        ),
        (
            ("masters", "collection/touched.tif"),
            object(b"under a prefix", "a", 2_000),
        ),
    ]);
    s3_endpoint::start(objects).await
}

/// The root `url` names on the endpoint at `address`, its requests signed
/// with `secret` and never retried.
///
/// # Errors
///
/// The URL is refused, or the client cannot be built.
fn root(url: &str, address: SocketAddr, secret: &str) -> Result<ObjectRoot, String> {
    init_tls();
    let (bucket, prefix) = parse_s3_url(url)?;
    let builder = AmazonS3Builder::new()
        .with_bucket_name(bucket)
        .with_endpoint(format!("http://{address}"))
        .with_access_key_id(ACCESS_KEY)
        .with_secret_access_key(secret)
        .with_retry(RetryConfig {
            max_retries: 0,
            ..RetryConfig::default()
        });
    ObjectRoot::from_builder(builder, prefix)
}

/// The bytes and version pair of the object `id` names under `root`.
///
/// # Errors
///
/// The identifier is refused, or does not resolve.
async fn resolve(root: &ObjectRoot, id: &str) -> Result<(Bytes, (u64, u64)), Box<dyn Error>> {
    Ok(root.resolve(&Identifier::decode(id)?).await?)
}

#[tokio::test]
async fn an_object_resolves_from_the_bucket_root_and_under_a_prefix() {
    let address = endpoint().await.expect("the endpoint starts");
    for (url, id, expected) in [
        ("s3://masters", "top.tif", "at the root"),
        ("s3://masters", "collection%2Fa.tif", "under a prefix"),
        ("s3://masters/collection", "a.tif", "under a prefix"),
        ("s3://masters/collection/", "a.tif", "under a prefix"),
    ] {
        let root = root(url, address, SECRET_KEY).expect("the root is built");
        let (bytes, (_, len)) = resolve(&root, id).await.expect("the object resolves");
        assert_eq!(bytes, expected, "{url} {id}");
        assert_eq!(usize::try_from(len), Ok(expected.len()), "{url} {id}");
    }
}

#[tokio::test]
async fn object_missing_key_is_not_found() {
    let address = endpoint().await.expect("the endpoint starts");
    let root = root("s3://masters/collection", address, SECRET_KEY).expect("the root is built");
    let refused = resolve(&root, "missing.tif")
        .await
        .expect_err("there is no such key");
    assert!(
        matches!(refused.downcast_ref(), Some(SourceError::NotFound)),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_refused_signature_is_an_io_error() {
    let address = endpoint().await.expect("the endpoint starts");
    let root = root("s3://masters/collection", address, "wrong").expect("the root is built");
    let refused = resolve(&root, "a.tif")
        .await
        .expect_err("the signature does not match");
    assert!(
        matches!(refused.downcast_ref(), Some(SourceError::Io(_))),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_closed_endpoint_is_an_io_error() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a free local port");
    let address = listener.local_addr().expect("the port is known");
    drop(listener);
    let root = root("s3://masters", address, SECRET_KEY).expect("the root is built");
    let refused = resolve(&root, "top.tif")
        .await
        .expect_err("nothing is listening");
    assert!(
        matches!(refused.downcast_ref(), Some(SourceError::Io(_))),
        "{refused:?}"
    );
}

#[tokio::test]
async fn the_version_pair_follows_the_etag_and_the_modification_time() {
    let address = endpoint().await.expect("the endpoint starts");
    let root = root("s3://masters/collection", address, SECRET_KEY).expect("the root is built");
    let (_, version) = resolve(&root, "a.tif").await.expect("the object resolves");
    let (_, again) = resolve(&root, "a.tif").await.expect("the object resolves");
    assert_eq!(version, again);
    // The same bytes, so the length half of the pair is equal.
    for changed in ["retagged.tif", "touched.tif"] {
        let (_, other) = resolve(&root, changed).await.expect("the object resolves");
        assert_ne!(version, other, "{changed}");
    }
}

#[test]
fn an_s3_url_names_a_bucket_and_a_prefix() {
    for (url, expected) in [
        ("s3://masters", ("masters", "")),
        ("s3://masters/", ("masters", "")),
        ("s3://masters/a/b", ("masters", "a/b")),
        ("s3://masters/a/b//", ("masters", "a/b")),
    ] {
        assert_eq!(parse_s3_url(url), Ok(expected), "{url}");
    }
}

#[test]
fn a_url_that_names_no_bucket_is_refused() {
    for (url, message) in [
        ("https://masters/a", "not an s3:// URL: https://masters/a"),
        ("s3://", "s3 URL has no bucket"),
        ("s3:///a", "s3 URL has no bucket"),
    ] {
        assert_eq!(parse_s3_url(url), Err(message.to_owned()), "{url}");
        assert_eq!(
            ObjectRoot::new(url, None).map(|_| ()),
            Err(message.to_owned()),
            "{url}"
        );
    }
}

#[test]
fn a_root_from_a_url_shows_its_prefix() {
    init_tls();
    let root = ObjectRoot::new("s3://masters/collection/", Some("http://127.0.0.1:9"))
        .expect("the root is built");
    assert_eq!(
        format!("{root:?}"),
        "ObjectRoot { prefix: \"collection\", .. }"
    );
}

#[test]
fn a_tls_provider_is_installed() {
    init_tls();
    assert!(CryptoProvider::get_default().is_some());
}
