// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The object-store backend, against an S3 endpoint served in this
//! process and the emulators of the other two stores.

#[path = "support/emulators.rs"]
pub mod emulators;
#[path = "support/s3_endpoint.rs"]
pub mod s3_endpoint;

extern crate alloc;

use alloc::sync::Arc;
use core::{error::Error, net::SocketAddr, str::FromStr as _};
use std::{collections::HashMap, fs, io};

use bytes::Bytes;
use iiif_core::{ident::Identifier, source::SourceError};
use iiif_harness::repository;
use iiif_sources::{ObjectRoot, init_tls};
use object_store::{
    RetryConfig,
    aws::AmazonS3Builder,
    gcp::{GoogleCloudStorage, GoogleCloudStorageBuilder, GoogleConfigKey},
    path::Path,
};
use rustls::crypto::CryptoProvider;
use tokio::net::TcpListener;

use crate::{
    emulators::{Settings, azure_store},
    s3_endpoint::{ACCESS_KEY, Object, SECRET_KEY},
};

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
            ("masters", "p~q/a.tif"),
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

/// The masters under `prefix` in the `masters` bucket at `address`, the
/// requests signed with `secret` and never retried.
///
/// # Errors
///
/// The client cannot be built.
fn s3_root(address: SocketAddr, prefix: &str, secret: &str) -> object_store::Result<ObjectRoot> {
    init_tls();
    let store = AmazonS3Builder::new()
        .with_bucket_name("masters")
        .with_endpoint(format!("http://{address}"))
        .with_allow_http(true)
        .with_access_key_id(ACCESS_KEY)
        .with_secret_access_key(secret)
        .with_retry(RetryConfig {
            max_retries: 0,
            ..RetryConfig::default()
        })
        .build()?;
    Ok(ObjectRoot::from_store(
        Arc::new(store),
        Path::parse(prefix)?,
    ))
}

/// The client of the bucket `masters` that `settings` give.
///
/// # Errors
///
/// A setting is not one of Google's, or the client cannot be built.
fn gcs_store(settings: &Settings) -> object_store::Result<GoogleCloudStorage> {
    let mut builder = GoogleCloudStorageBuilder::new().with_bucket_name("masters");
    for (variable, value) in settings {
        let key = GoogleConfigKey::from_str(&variable.to_ascii_lowercase())?;
        builder = builder.with_config(key, value);
    }
    builder.build()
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
async fn each_store_gives_a_master() {
    const NAME: &str = "collection/rgb_pyramid.tif";
    let master = fs::read(repository("tests/fixtures/rgb_pyramid.tif"))
        .map(Bytes::from)
        .expect("the fixture is committed");
    let objects = [(NAME, master.clone())];
    let s3 = s3_endpoint::start(HashMap::from([(
        ("masters", NAME),
        Object::new(master.clone(), "master", 1_000),
    )]))
    .await
    .expect("the endpoint starts");
    let gcs = emulators::gcs(&objects).expect("fake-gcs-server starts");
    let azure = emulators::azure(&objects).await.expect("Azurite starts");
    init_tls();
    let gcs_client = gcs_store(gcs.settings()).expect("the client is built");
    let azure_client = azure_store(azure.settings()).expect("the client is built");
    for (store, root) in [
        (
            "S3",
            s3_root(s3, "collection", SECRET_KEY).expect("the root is built"),
        ),
        (
            "GCS",
            ObjectRoot::from_store(Arc::new(gcs_client), "collection".into()),
        ),
        (
            "Azure",
            ObjectRoot::from_store(Arc::new(azure_client), "collection".into()),
        ),
    ] {
        let (bytes, version) = resolve(&root, "rgb_pyramid.tif").await.expect(store);
        // Not `assert_eq!`: a failure would print two whole images.
        assert!(bytes == master, "{store} gives other bytes");
        assert_eq!(usize::try_from(version.1), Ok(master.len()), "{store}");
        let (_, again) = resolve(&root, "rgb_pyramid.tif").await.expect(store);
        assert_eq!(version, again, "{store}");
        let refused = resolve(&root, "missing.tif")
            .await
            .expect_err("there is no such object");
        assert!(
            matches!(refused.downcast_ref(), Some(SourceError::NotFound)),
            "{store}: {refused:?}"
        );
    }
}

#[tokio::test]
async fn an_object_resolves_from_the_bucket_root_and_under_a_prefix() {
    let address = endpoint().await.expect("the endpoint starts");
    for (prefix, id, expected) in [
        ("", "top.tif", "at the root"),
        ("", "collection%2Fa.tif", "under a prefix"),
        ("collection", "a.tif", "under a prefix"),
        ("p~q", "a.tif", "under a prefix"),
    ] {
        let root = s3_root(address, prefix, SECRET_KEY).expect("the root is built");
        let (bytes, (_, len)) = resolve(&root, id).await.expect("the object resolves");
        assert_eq!(bytes, expected, "{prefix} {id}");
        assert_eq!(usize::try_from(len), Ok(expected.len()), "{prefix} {id}");
    }
}

#[tokio::test]
async fn object_missing_key_is_not_found() {
    let address = endpoint().await.expect("the endpoint starts");
    let root = s3_root(address, "collection", SECRET_KEY).expect("the root is built");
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
    let root = s3_root(address, "collection", "wrong").expect("the root is built");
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
    let root = s3_root(address, "", SECRET_KEY).expect("the root is built");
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
    let root = s3_root(address, "collection", SECRET_KEY).expect("the root is built");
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
fn a_root_from_an_address_shows_its_prefix() {
    let root = ObjectRoot::new("s3://masters/collection/", Some("http://127.0.0.1:9"))
        .expect("the root is built");
    assert_eq!(
        format!("{root:?}"),
        "ObjectRoot { prefix: Path { raw: \"collection\" }, .. }"
    );
}

#[test]
fn opening_an_object_root_installs_a_tls_provider() {
    ObjectRoot::new("s3://masters", None).expect("the root is built");
    assert!(CryptoProvider::get_default().is_some());
}
