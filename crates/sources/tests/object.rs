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
use core::{error::Error, iter, net::SocketAddr, str::FromStr as _, time::Duration};
use std::{
    collections::HashMap,
    fs,
    io::{self, Read as _, Seek as _, SeekFrom},
    time::Instant,
};

use bytes::Bytes;
use iiif_core::{ident::Identifier, source::SourceError};
use iiif_harness::{health, local::CLOSED, repository};
use iiif_sources::{BlockCache, ListError, ObjectEntry, ObjectMaster, ObjectRoot, init_tls};
use object_store::{
    ClientConfigKey, ObjectStore, RetryConfig,
    aws::{AmazonS3, AmazonS3Builder, AmazonS3ConfigKey},
    azure::{AzureConfigKey, MicrosoftAzure, MicrosoftAzureBuilder},
    gcp::{GoogleCloudStorage, GoogleCloudStorageBuilder, GoogleConfigKey},
    path::Path,
};
use rustls::crypto::CryptoProvider;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
    task::spawn_blocking,
    time::sleep,
};

use crate::{
    emulators::Settings,
    s3_endpoint::{ACCESS_KEY, Endpoint, Object, SECRET_KEY},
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
    let started = s3_endpoint::start(objects).await?;
    Ok(started.address())
}

/// The longest a call to a store that answers may take: long enough never to
/// end one.
const AMPLE: Duration = Duration::from_secs(60);

/// What builds a client of the `masters` bucket at `address`, its requests
/// signed with `secret`.
fn s3_builder(address: SocketAddr, secret: &str) -> AmazonS3Builder {
    init_tls();
    AmazonS3Builder::new()
        .with_bucket_name("masters")
        .with_endpoint(format!("http://{address}"))
        .with_allow_http(true)
        .with_access_key_id(ACCESS_KEY)
        .with_secret_access_key(secret)
}

/// The client of the `masters` bucket at `address`, its requests signed with
/// `secret` and never retried.
///
/// # Errors
///
/// The client cannot be built.
fn s3_store(address: SocketAddr, secret: &str) -> object_store::Result<AmazonS3> {
    s3_builder(address, secret)
        .with_retry(RetryConfig {
            max_retries: 0,
            ..RetryConfig::default()
        })
        .build()
}

/// The masters under `prefix` in the bucket that [`s3_store`] is a client of.
///
/// # Errors
///
/// The client cannot be built, or `prefix` is no path.
fn s3_root(address: SocketAddr, prefix: &str, secret: &str) -> object_store::Result<ObjectRoot> {
    Ok(ObjectRoot::from_store(
        Arc::new(s3_store(address, secret)?),
        Path::parse(prefix)?,
        AMPLE,
        Arc::new(BlockCache::new(0)),
    ))
}

/// The client of the bucket `masters` that `settings` give.
///
/// # Errors
///
/// A setting is not one of Google's, or the client cannot be built.
fn gcs_store(settings: &Settings) -> object_store::Result<GoogleCloudStorage> {
    init_tls();
    let mut builder = GoogleCloudStorageBuilder::new().with_bucket_name("masters");
    for (variable, value) in settings {
        let key = GoogleConfigKey::from_str(&variable.to_ascii_lowercase())?;
        builder = builder.with_config(key, value);
    }
    builder.build()
}

/// The client of the container `masters` that `settings` give.
///
/// # Errors
///
/// A setting is not one of Azure's, or the client cannot be built.
fn azure_store(settings: &Settings) -> object_store::Result<MicrosoftAzure> {
    let mut builder = MicrosoftAzureBuilder::new().with_container_name("masters");
    for (variable, value) in settings {
        let key = AzureConfigKey::from_str(&variable.to_ascii_lowercase())?;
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
    let mut master = root.resolve(&Identifier::decode(id)?).await?;
    let version = master.source_version();
    let read = spawn_blocking(move || {
        let mut bytes = Vec::new();
        master.read_to_end(&mut bytes).map(|_| bytes)
    });
    Ok((read.await??.into(), version))
}

/// `length` bytes of `master` from `start` on, read as a decoder reads them.
///
/// # Errors
///
/// The bytes cannot be read, or end before that.
async fn read_at(
    mut master: ObjectMaster,
    start: u64,
    length: usize,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let read = spawn_blocking(move || {
        master.seek(SeekFrom::Start(start))?;
        let mut bytes = vec![0; length];
        master.read_exact(&mut bytes)?;
        Ok::<_, io::Error>(bytes)
    });
    Ok(read.await??)
}

/// Keys, each with the prefix of the root it is asked of and the identifier
/// that names it there.
const NAMED: [(&str, &str, &str); 9] = [
    ("collection", "%C3%A9.tif", "collection/é.tif"),
    ("collection", "a~b.tif", "collection/a~b.tif"),
    ("collection", "a%5B1%5D.tif", "collection/a[1].tif"),
    ("collection", "a%231.tif", "collection/a#1.tif"),
    ("collection", "a%251.tif", "collection/a%1.tif"),
    (
        "collection",
        "%E6%97%A5%E6%9C%AC%2F%E8%AA%9E.jp2",
        "collection/日本/語.jp2",
    ),
    ("collection", "a%201.tif", "collection/a 1.tif"),
    ("collection", "%25C3%25A9.tif", "collection/%C3%A9.tif"),
    ("p~q", "%C3%A9~.tif", "p~q/é~.tif"),
];

#[tokio::test]
async fn each_store_gives_a_master() {
    const NAME: &str = "collection/rgb_pyramid.tif";
    let master = fs::read(repository("tests/fixtures/rgb_pyramid.tif"))
        .map(Bytes::from)
        .expect("the fixture is committed");
    // Each of the others holds its own key, so one cannot pass for another.
    let mut objects = vec![(NAME, master.clone())];
    objects.extend(NAMED.map(|(_, _, key)| (key, Bytes::from_static(key.as_bytes()))));
    let s3 = s3_endpoint::start(
        objects
            .iter()
            .map(|(key, bytes)| {
                let object = Object::new(bytes.clone(), "master", 1_000);
                (("masters", *key), object)
            })
            .collect(),
    )
    .await
    .expect("the endpoint starts");
    let gcs = emulators::gcs(&objects).expect("fake-gcs-server starts");
    let azure = emulators::azure(&objects).await.expect("Azurite starts");
    let s3_client = s3_store(s3.address(), SECRET_KEY).expect("the client is built");
    let gcs_client = gcs_store(gcs.settings()).expect("the client is built");
    let azure_client = azure_store(azure.settings()).expect("the client is built");
    let clients: [(&str, Arc<dyn ObjectStore>); 3] = [
        ("S3", Arc::new(s3_client)),
        ("GCS", Arc::new(gcs_client)),
        ("Azure", Arc::new(azure_client)),
    ];
    for (store, client) in clients {
        let under = |prefix| {
            let path = Path::parse(prefix).expect("a path");
            ObjectRoot::from_store(
                Arc::clone(&client),
                path,
                AMPLE,
                Arc::new(BlockCache::new(0)),
            )
        };
        let root = under("collection");
        let (bytes, version) = resolve(&root, "rgb_pyramid.tif").await.expect(store);
        // Not `assert_eq!`: a failure would print two whole images.
        assert!(bytes == master, "{store} gives other bytes");
        assert_eq!(usize::try_from(version.1), Ok(master.len()), "{store}");
        // A part of it, in the version `head` named.
        let pyramid = Identifier::decode("rgb_pyramid.tif").expect("an identifier");
        let resolved = root.resolve(&pyramid).await.expect(store);
        let part = read_at(resolved, 20_000, 1_000).await.expect(store);
        assert_eq!(Some(&*part), master.get(20_000..21_000), "{store}");
        let (_, again) = resolve(&root, "rgb_pyramid.tif").await.expect(store);
        assert_eq!(version, again, "{store}");
        let refused = resolve(&root, "missing.tif")
            .await
            .expect_err("there is no such object");
        assert!(
            matches!(refused.downcast_ref(), Some(SourceError::NotFound)),
            "{store}: {refused:?}"
        );
        for (prefix, id, key) in NAMED {
            let named = resolve(&under(prefix), id).await;
            assert_eq!(
                named.map(|(held, _)| held).map_err(|err| err.to_string()),
                Ok(Bytes::from_static(key.as_bytes())),
                "{store}: {key}"
            );
        }
    }
}

#[tokio::test]
async fn an_emulator_given_a_taken_port_starts_on_another() {
    let held = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a free local port");
    let taken = held.local_addr().expect("the port is known");
    let mut first = Some(taken);
    let gcs = emulators::gcs_at(
        &[("a.tif", Bytes::from_static(b"an object"))],
        || first.take().map_or_else(emulators::system_address, Ok),
        health::LIMIT,
    )
    .expect("fake-gcs-server starts");
    let at_the_taken = format!("\"http://{taken}\"");
    assert!(
        gcs.settings()
            .iter()
            .all(|(_, value)| !value.contains(&at_the_taken)),
        "a client is sent to the test's own listener: {:?}",
        gcs.settings()
    );
    let client = gcs_store(gcs.settings()).expect("the client is built");
    let root = ObjectRoot::from_store(
        Arc::new(client),
        Path::default(),
        AMPLE,
        Arc::new(BlockCache::new(0)),
    );
    let (bytes, _) = resolve(&root, "a.tif").await.expect("the object resolves");
    assert_eq!(bytes, "an object");
}

#[tokio::test]
async fn an_emulator_that_gets_no_port_says_why_at_the_limit() {
    let held = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a free local port");
    let taken = held.local_addr().expect("the port is known");
    let refused = emulators::gcs_at(&[], || Ok(taken), Duration::from_secs(5))
        .err()
        .expect("the port is taken")
        .to_string();
    assert!(refused.starts_with("fake-gcs-server: "), "{refused}");
    assert!(
        refused.contains(&format!("listen tcp {taken}: bind: ")),
        "{refused}"
    );
}

#[tokio::test]
async fn a_percent_encoded_key_is_named_by_its_own_letters() {
    const KEY: &str = "%C3%A9.tif";
    let object = Object::new(Bytes::from_static(b"encoded"), "encoded", 1_000);
    let encoded = s3_endpoint::start(HashMap::from([(("masters", KEY), object)]))
        .await
        .expect("the endpoint starts");
    let root = s3_root(encoded.address(), "", SECRET_KEY).expect("the root is built");
    // Decoded, this is `é.tif`, which the bucket does not hold.
    let refused = resolve(&root, "%C3%A9.tif")
        .await
        .expect_err("there is no such key");
    assert!(
        matches!(refused.downcast_ref(), Some(SourceError::NotFound)),
        "{refused:?}"
    );
    let (bytes, _) = resolve(&root, "%25C3%25A9.tif")
        .await
        .expect("the object resolves");
    assert_eq!(bytes, "encoded");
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
    let root = s3_root(CLOSED, "", SECRET_KEY).expect("the root is built");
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
    let root = ObjectRoot::new(
        "s3://masters/collection/",
        Some("http://127.0.0.1:9"),
        Duration::from_secs(1),
        Arc::new(BlockCache::new(0)),
    )
    .expect("the root is built");
    assert_eq!(
        format!("{root:?}"),
        "ObjectRoot { prefix: Path { raw: \"collection\" }, .. }"
    );
}

#[test]
fn opening_an_object_root_installs_a_tls_provider() {
    let cache = Arc::new(BlockCache::new(0));
    ObjectRoot::new("s3://masters", None, Duration::from_secs(1), cache)
        .expect("the root is built");
    assert!(CryptoProvider::get_default().is_some());
}

/// Bytes in a block, the unit a master is fetched in.
const BLOCK: usize = 64 * 1024;

/// An object of four whole blocks and a short one, no two alike.
fn five_blocks() -> Bytes {
    (0_u8..5)
        .flat_map(|index| iter::repeat_n(index, BLOCK))
        .take(4 * BLOCK + 100)
        .collect()
}

/// The endpoint that holds `bytes` as `a.tif`, and the root of its bucket,
/// which keeps blocks in `cache`.
///
/// # Errors
///
/// The endpoint does not start, or the client cannot be built.
async fn holding(
    bytes: Bytes,
    cache: Arc<BlockCache>,
) -> Result<(Endpoint, ObjectRoot), Box<dyn Error>> {
    let object = Object::new(bytes, "a", 1_000);
    let endpoint = s3_endpoint::start(HashMap::from([(("masters", "a.tif"), object)])).await?;
    let store = s3_store(endpoint.address(), SECRET_KEY)?;
    let root = ObjectRoot::from_store(Arc::new(store), Path::default(), AMPLE, cache);
    Ok((endpoint, root))
}

/// The object `a.tif` under `root`.
///
/// # Errors
///
/// It does not resolve.
async fn a_tif(root: &ObjectRoot) -> Result<ObjectMaster, Box<dyn Error>> {
    Ok(root.resolve(&Identifier::decode("a.tif")?).await?)
}

#[tokio::test]
async fn resolving_an_object_reads_none_of_it() {
    let (endpoint, root) = holding(five_blocks(), Arc::new(BlockCache::new(0)))
        .await
        .expect("the endpoint starts");
    let _held = endpoint.hold().await;
    let master = a_tif(&root).await.expect("the object resolves");
    assert_eq!(endpoint.served(), (1, 0, 0));
    assert_eq!(
        format!("{master:?}"),
        "ObjectMaster { path: Path { raw: \"a.tif\" }, position: 0, .. }"
    );
}

#[tokio::test]
async fn a_read_fetches_the_blocks_it_lacks_in_one_request() {
    let bytes = five_blocks();
    let (endpoint, root) = holding(bytes.clone(), Arc::new(BlockCache::new(1 << 20)))
        .await
        .expect("the endpoint starts");
    // Where each read starts and ends, and the requests and bytes it takes.
    for (start, end, gets, fetched) in [
        // Inside the first block, and then in it again.
        (10, 30, 1, BLOCK),
        (500, 520, 0, 0),
        // The last block, which is short.
        (4 * BLOCK, 4 * BLOCK + 100, 1, 100),
        // The third block, to its last byte.
        (2 * BLOCK, 3 * BLOCK, 1, BLOCK),
        // All of it: one request spans what is missing on both its sides.
        (0, 4 * BLOCK + 100, 1, 3 * BLOCK),
        (0, 4 * BLOCK + 100, 0, 0),
    ] {
        let expected = bytes.get(start..end).expect("it is in the object");
        let master = a_tif(&root).await.expect("the object resolves");
        let from = u64::try_from(start).expect("it is small");
        let read = read_at(master, from, expected.len())
            .await
            .expect("the bytes are read");
        // Not `assert_eq!`: a failure would print whole blocks.
        assert!(expected == read, "{start}..{end}");
        assert_eq!(endpoint.served(), (1, gets, fetched), "{start}..{end}");
    }
    assert_eq!(endpoint.most_waiting(), 1);
}

#[tokio::test]
async fn a_run_longer_than_the_cache_evicts_nothing() {
    let bytes = five_blocks();
    let cache = Arc::new(BlockCache::new(2 * 0x1_0000));
    let (endpoint, root) = holding(bytes.clone(), cache)
        .await
        .expect("the endpoint starts");
    // The last block, a run of one more than the cache holds, and the last
    // block again.
    for (start, length, gets, fetched) in [
        (4 * 0x1_0000, 100, 1, 100),
        (0, 3 * BLOCK, 1, 3 * BLOCK),
        (4 * 0x1_0000, 100, 0, 0),
        (0, 3 * BLOCK, 1, 3 * BLOCK),
    ] {
        let master = a_tif(&root).await.expect("the object resolves");
        read_at(master, start, length)
            .await
            .expect("the bytes are read");
        assert_eq!(endpoint.served(), (1, gets, fetched), "{start}+{length}");
    }
}

#[tokio::test]
async fn small_reads_of_a_block_are_one_request_with_no_cache() {
    let (endpoint, root) = holding(five_blocks(), Arc::new(BlockCache::new(0)))
        .await
        .expect("the endpoint starts");
    let mut master = a_tif(&root).await.expect("the object resolves");
    let read = spawn_blocking(move || {
        let mut two = [0; 2];
        // The third read is of the second block.
        for start in [0, 0xFFFE, 0x1_0000, 0x1_0004] {
            master.seek(SeekFrom::Start(start))?;
            master.read_exact(&mut two)?;
        }
        Ok::<_, io::Error>(two)
    });
    let last = read.await.expect("the reads end").expect("the bytes");
    assert_eq!(last, [1, 1]);
    assert_eq!(endpoint.served(), (1, 2, 2 * BLOCK));
}

#[tokio::test]
async fn a_master_replaced_after_it_resolved_is_not_read() {
    let bytes = five_blocks();
    let (endpoint, root) = holding(bytes.clone(), Arc::new(BlockCache::new(0)))
        .await
        .expect("the endpoint starts");
    for (what, other) in [
        ("another tag", Object::new(bytes.clone(), "b", 1_000)),
        ("another time", Object::new(bytes.clone(), "b", 2_000)),
        (
            "another size",
            Object::new(bytes.slice(..BLOCK), "b", 2_000),
        ),
    ] {
        let resolved = a_tif(&root).await.expect("the object resolves");
        endpoint.replace("a.tif", other);
        let refused = read_at(resolved, 0, 10).await.expect_err(what);
        assert_eq!(
            refused.to_string(),
            "the master changed while it was read",
            "{what}"
        );
        let again = a_tif(&root).await.expect("the object resolves");
        assert_eq!(read_at(again, 0, 10).await.expect(what), [0; 10], "{what}");
    }
}

#[tokio::test]
async fn two_roots_share_a_cache_and_no_block() {
    let cache = Arc::new(BlockCache::new(1 << 20));
    for bytes in ["one", "two"] {
        // One key and one version: only the root tells them apart.
        let (_endpoint, root) = holding(bytes.into(), Arc::clone(&cache))
            .await
            .expect("the endpoint starts");
        let (read, _) = resolve(&root, "a.tif").await.expect("the object resolves");
        assert_eq!(read, bytes);
    }
}

/// The root of what is under `prefix` in a bucket that holds `keys`, each an
/// object whose bytes are its own key.
///
/// # Errors
///
/// The endpoint does not start, or the client cannot be built.
async fn holding_keys(
    keys: &[&'static str],
    prefix: &str,
    secret: &str,
) -> Result<ObjectRoot, Box<dyn Error>> {
    let objects = keys
        .iter()
        .map(|key| {
            let object = Object::new(Bytes::from_static(key.as_bytes()), "a", 1_000);
            (("masters", *key), object)
        })
        .collect();
    let endpoint = s3_endpoint::start(objects).await?;
    Ok(s3_root(endpoint.address(), prefix, secret)?)
}

/// What `root` lists of `folder`: the key of each entry, and whether it is a
/// folder.
///
/// # Errors
///
/// As [`ObjectRoot::list`].
async fn listed(root: &ObjectRoot, folder: &ObjectEntry) -> Result<Vec<(String, bool)>, ListError> {
    let entries = root.list(folder).await?;
    Ok(entries
        .iter()
        .map(|entry| (root.key_of(entry), entry.is_folder()))
        .collect())
}

/// The bytes of the object `entry` under `root`.
///
/// # Errors
///
/// There is no such object, or it cannot be read.
async fn bytes_of(root: &ObjectRoot, entry: &ObjectEntry) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut master = root.open(entry).await?;
    let read = spawn_blocking(move || {
        let mut bytes = Vec::new();
        master.read_to_end(&mut bytes).map(|_| bytes)
    });
    Ok(read.await??)
}

#[tokio::test]
async fn a_folder_lists_what_is_directly_in_it_by_name() {
    // The folder `p/m` has an object of its own name, which some tools make.
    const KEYS: [&str; 4] = ["p/z.tif", "p/m/b.tif", "p/m/", "p/a.tif"];
    for (prefix, under) in [("", "p/"), ("p", "")] {
        let root = holding_keys(&KEYS, prefix, SECRET_KEY)
            .await
            .expect("the root is built");
        let top = root.folder();
        assert_eq!((root.key_of(&top), top.is_folder()), (String::new(), true));
        let p = if prefix.is_empty() {
            assert_eq!(
                listed(&root, &top).await.expect("it lists"),
                [("p".to_owned(), true)]
            );
            root.list(&top).await.expect("it lists").remove(0)
        } else {
            top
        };
        assert_eq!(
            listed(&root, &p).await.expect("it lists"),
            [
                (format!("{under}a.tif"), false),
                (format!("{under}m"), true),
                (format!("{under}z.tif"), false),
            ],
            "{prefix:?}"
        );
        let entries = root.list(&p).await.expect("it lists");
        let [a, m, _] = <[_; 3]>::try_from(entries).expect("three entries");
        assert_eq!(bytes_of(&root, &a).await.expect("it opens"), b"p/a.tif");
        assert_eq!(
            listed(&root, &m).await.expect("it lists"),
            [(format!("{under}m/b.tif"), false)],
            "{prefix:?}"
        );
    }
}

#[tokio::test]
async fn a_name_with_nothing_under_it_is_an_objects() {
    let root = holding_keys(&["p/a.tif"], "p/a.tif", SECRET_KEY)
        .await
        .expect("the root is built");
    let entries = root.list(&root.folder()).await.expect("it lists");
    let [object] = <[_; 1]>::try_from(entries).expect("one entry");
    assert_eq!(
        (root.key_of(&object), object.is_folder()),
        (String::new(), false)
    );
    assert_eq!(
        bytes_of(&root, &object).await.expect("it opens"),
        b"p/a.tif"
    );
}

#[tokio::test]
async fn an_empty_bucket_and_an_empty_folder_list_nothing() {
    for (keys, prefix) in [(&[][..], ""), (&["p/"], "p")] {
        let root = holding_keys(keys, prefix, SECRET_KEY)
            .await
            .expect("the root is built");
        assert_eq!(
            listed(&root, &root.folder()).await.expect("it lists"),
            [],
            "{prefix:?}"
        );
    }
}

#[tokio::test]
async fn a_key_the_client_has_no_path_for_is_told_from_a_refused_listing() {
    let odd = holding_keys(&["e/a.tif", "e//f.tif"], "e", SECRET_KEY)
        .await
        .expect("the root is built");
    let unnamed = odd
        .list(&odd.folder())
        .await
        .expect_err("a segment is empty");
    assert!(matches!(unnamed, ListError::UnnamedKey(_)), "{unnamed:?}");
    assert_eq!(
        unnamed.to_string(),
        "Encountered object with invalid path: Path \"e//\" contained empty path segment"
    );
    let refusing = holding_keys(&["a.tif"], "", "wrong")
        .await
        .expect("the root is built");
    let refused = refusing
        .list(&refusing.folder())
        .await
        .expect_err("the signature does not match");
    assert!(matches!(refused, ListError::Io(_)), "{refused:?}");
    assert!(
        refused.to_string().contains("SignatureDoesNotMatch"),
        "{refused}"
    );
}

/// The limit that the tests of one wait for.
const LIMIT: Duration = Duration::from_secs(1);

/// What a call that took [`LIMIT`] says.
const LATE: &str = "the store did not answer within 1s";

/// Whether a call that started at `started` ended at [`LIMIT`], and less than
/// `late` after its start.
fn ended_at_the_limit(started: Instant, late: Duration) -> bool {
    (LIMIT..late).contains(&started.elapsed())
}

#[tokio::test]
async fn a_store_that_never_answers_fails_at_the_limit() {
    let late = Duration::from_secs(2);
    // The system accepts for it, and nothing is ever sent.
    let silent = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a free local port");
    let address = silent.local_addr().expect("the port is known");
    let store = s3_store(address, SECRET_KEY).expect("the client is built");
    let cache = Arc::new(BlockCache::new(0));
    let root = ObjectRoot::from_store(Arc::new(store), Path::default(), LIMIT, Arc::clone(&cache));
    let asked = Instant::now();
    let unresolved = a_tif(&root).await.expect_err("nothing answers");
    assert!(ended_at_the_limit(asked, late), "{:?}", asked.elapsed());
    assert_eq!(unresolved.to_string(), format!("source I/O error: {LATE}"));
    let listing = Instant::now();
    let unlisted = root
        .list(&root.folder())
        .await
        .expect_err("nothing answers");
    assert!(ended_at_the_limit(listing, late), "{:?}", listing.elapsed());
    assert_eq!(unlisted.to_string(), LATE);

    // One that names the object, and then gives none of its bytes.
    let object = Object::new(five_blocks(), "a", 1_000);
    let endpoint = s3_endpoint::start(HashMap::from([(("masters", "a.tif"), object)]))
        .await
        .expect("the endpoint starts");
    let naming = s3_store(endpoint.address(), SECRET_KEY).expect("the client is built");
    let named = ObjectRoot::from_store(Arc::new(naming), Path::default(), LIMIT, cache);
    let master = a_tif(&named).await.expect("the object resolves");
    let _held = endpoint.hold().await;
    let reading = Instant::now();
    let unread = read_at(master, 0, 10).await.expect_err("nothing answers");
    assert!(ended_at_the_limit(reading, late), "{:?}", reading.elapsed());
    assert_eq!(unread.to_string(), LATE);
}

#[tokio::test]
async fn a_store_that_fails_and_then_goes_silent_fails_at_the_limit() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a free local port");
    let address = listener.local_addr().expect("the port is known");
    let failing = tokio::spawn(async move {
        let (mut connection, _) = listener.accept().await?;
        let mut request = [0; 4096];
        let read = connection.read(&mut request).await?;
        sleep(Duration::from_millis(900)).await;
        connection
            .write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\n\r\n")
            .await?;
        // Kept open, with the listener, for the tries that follow.
        Ok::<_, io::Error>((read, connection, listener))
    });
    // It tries again as a root from an address does.
    let store = s3_builder(address, SECRET_KEY)
        .with_config(
            AmazonS3ConfigKey::Client(ClientConfigKey::Timeout),
            "1 second",
        )
        .with_retry(RetryConfig {
            retry_timeout: LIMIT,
            ..RetryConfig::default()
        })
        .build()
        .expect("the client is built");
    let root = ObjectRoot::from_store(
        Arc::new(store),
        Path::default(),
        LIMIT,
        Arc::new(BlockCache::new(0)),
    );
    let asked = Instant::now();
    let refused = a_tif(&root).await.expect_err("nothing answers in time");
    let late = Duration::from_millis(1_500);
    assert!(ended_at_the_limit(asked, late), "{:?}", asked.elapsed());
    assert_eq!(refused.to_string(), format!("source I/O error: {LATE}"));
    let (read, ..) = failing.await.expect("it ends").expect("it answers");
    assert!(read > 0, "no request came");
}
