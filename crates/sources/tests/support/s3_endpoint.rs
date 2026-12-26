// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! An S3 endpoint served in the test's own process: real sockets, checked
//! signatures and the S3 protocol, no network. It counts what it serves.

extern crate alloc;

use alloc::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use core::{
    net::SocketAddr,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};
use std::{
    collections::HashMap,
    io,
    sync::{Mutex, MutexGuard, PoisonError},
    time::UNIX_EPOCH,
};

use bytes::Bytes;
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    server::conn::auto,
};
use s3s::{
    S3, S3Error, S3Request, S3Response, S3Result,
    auth::SimpleAuth,
    dto::{
        CommonPrefix, ETag, GetObjectInput, GetObjectOutput, HeadObjectInput, HeadObjectOutput,
        ListObjectsV2Input, ListObjectsV2Output, Object as Listed, Range, StreamingBlob, Timestamp,
    },
    s3_error,
    service::S3ServiceBuilder,
};
use tokio::{
    net::TcpListener,
    sync::{OwnedRwLockWriteGuard, RwLock},
};

/// The access key the endpoint accepts.
pub(crate) const ACCESS_KEY: &str = "test-access-key";
/// The secret its requests are signed with.
pub(crate) const SECRET_KEY: &str = "test-secret-key";

/// One stored object.
#[derive(Clone)]
pub(crate) struct Object {
    bytes: Bytes,
    etag: &'static str,
    modified: u64,
}

impl Object {
    /// An object last modified `modified` seconds after the epoch.
    pub(crate) const fn new(bytes: Bytes, etag: &'static str, modified: u64) -> Self {
        Self {
            bytes,
            etag,
            modified,
        }
    }

    /// Its tag, as an answer names it.
    fn tag(&self) -> ETag {
        ETag::Strong(self.etag.to_owned())
    }

    /// When it was last modified, as an answer names it.
    fn modified(&self) -> Option<Timestamp> {
        UNIX_EPOCH
            .checked_add(Duration::from_secs(self.modified))
            .map(Into::into)
    }
}

/// Objects by bucket and key.
pub(crate) type Objects = HashMap<(&'static str, &'static str), Object>;

/// What an endpoint holds, and has done.
struct State {
    objects: Mutex<Objects>,
    /// Requests that read no object, which are `HEAD`s and listings, `GET`
    /// requests, and bytes of objects, since they were last asked for.
    unread: AtomicUsize,
    gets: AtomicUsize,
    bytes: AtomicUsize,
    /// `GET` requests that wait for an answer, and the most there have been.
    waiting: AtomicUsize,
    most_waiting: AtomicUsize,
    /// Every `GET` reads it before it is answered, so a writer holds them up.
    gate: Arc<RwLock<()>>,
}

/// The store itself, shared by the connections and the test.
#[derive(Clone)]
struct Store(Arc<State>);

impl Store {
    /// The objects; a test that panicked has failed already.
    fn objects(&self) -> MutexGuard<'_, Objects> {
        self.0
            .objects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The object `key` names in `bucket`.
    ///
    /// # Errors
    ///
    /// There is none.
    fn object(&self, bucket: &str, key: &str) -> S3Result<Object> {
        let object = self.objects().get(&(bucket, key)).cloned();
        object.ok_or_else(|| s3_error!(NoSuchKey))
    }
}

/// The part of `bytes` that `range` asks for, and its `Content-Range`.
///
/// # Errors
///
/// None of `bytes` is in the range.
fn part(bytes: &Bytes, range: Range) -> S3Result<(Bytes, String)> {
    let size = bytes.len();
    let asked = range.check(size.try_into().map_err(S3Error::internal_error)?)?;
    let start = usize::try_from(asked.start).map_err(S3Error::internal_error)?;
    let end = usize::try_from(asked.end).map_err(S3Error::internal_error)?;
    let last = end.saturating_sub(1);
    Ok((
        bytes.slice(start..end),
        format!("bytes {start}-{last}/{size}"),
    ))
}

#[async_trait::async_trait]
impl S3 for Store {
    async fn head_object(
        &self,
        request: S3Request<HeadObjectInput>,
    ) -> S3Result<S3Response<HeadObjectOutput>> {
        self.0.unread.fetch_add(1, Ordering::SeqCst);
        let object = self.object(&request.input.bucket, &request.input.key)?;
        Ok(S3Response::new(HeadObjectOutput {
            content_length: i64::try_from(object.bytes.len()).ok(),
            e_tag: Some(object.tag()),
            last_modified: object.modified(),
            ..HeadObjectOutput::default()
        }))
    }

    async fn list_objects_v2(
        &self,
        request: S3Request<ListObjectsV2Input>,
    ) -> S3Result<S3Response<ListObjectsV2Output>> {
        self.0.unread.fetch_add(1, Ordering::SeqCst);
        let under = request.input.prefix.unwrap_or_default();
        let objects = self.objects().clone();
        // In the order of their keys, as a store lists them.
        let held: BTreeMap<_, _> = objects
            .into_iter()
            .filter(|((bucket, _), _)| *bucket == request.input.bucket)
            .map(|((_, key), object)| (key, object))
            .collect();
        let mut folders = BTreeSet::new();
        let mut contents = Vec::new();
        for (key, object) in held {
            let Some(rest) = key.strip_prefix(&*under) else {
                continue;
            };
            if let Some((folder, _)) = rest.split_once('/') {
                folders.insert(format!("{under}{folder}/"));
            } else {
                contents.push(Listed {
                    key: Some(key.to_owned()),
                    size: i64::try_from(object.bytes.len()).ok(),
                    e_tag: Some(object.tag()),
                    last_modified: object.modified(),
                    ..Listed::default()
                });
            }
        }
        let common_prefixes = folders
            .into_iter()
            .map(|folder| CommonPrefix {
                prefix: Some(folder),
            })
            .collect();
        Ok(S3Response::new(ListObjectsV2Output {
            contents: Some(contents),
            common_prefixes: Some(common_prefixes),
            ..ListObjectsV2Output::default()
        }))
    }

    async fn get_object(
        &self,
        request: S3Request<GetObjectInput>,
    ) -> S3Result<S3Response<GetObjectOutput>> {
        self.0.gets.fetch_add(1, Ordering::SeqCst);
        let others = self.0.waiting.fetch_add(1, Ordering::SeqCst);
        self.0
            .most_waiting
            .fetch_max(others.saturating_add(1), Ordering::SeqCst);
        drop(self.0.gate.read().await);
        self.0.waiting.fetch_sub(1, Ordering::SeqCst);
        let object = self.object(&request.input.bucket, &request.input.key)?;
        let (bytes, content_range) = match request.input.range {
            Some(range) => {
                let (bytes, named) = part(&object.bytes, range)?;
                (bytes, Some(named))
            }
            None => (object.bytes.clone(), None),
        };
        self.0.bytes.fetch_add(bytes.len(), Ordering::SeqCst);
        Ok(S3Response::new(GetObjectOutput {
            content_length: i64::try_from(bytes.len()).ok(),
            body: Some(StreamingBlob::from(bytes)),
            content_range,
            e_tag: Some(object.tag()),
            last_modified: object.modified(),
            ..GetObjectOutput::default()
        }))
    }
}

/// A running endpoint. It serves until the test ends.
pub(crate) struct Endpoint {
    address: SocketAddr,
    store: Store,
}

impl Endpoint {
    /// Where it listens.
    pub(crate) const fn address(&self) -> SocketAddr {
        self.address
    }

    /// The requests that read no object, which are `HEAD`s and listings, the
    /// `GET` requests and the bytes it has served since this was last asked.
    pub(crate) fn served(&self) -> (usize, usize, usize) {
        let taken = |count: &AtomicUsize| count.swap(0, Ordering::SeqCst);
        let done = &self.store.0;
        (taken(&done.unread), taken(&done.gets), taken(&done.bytes))
    }

    /// The most `GET` requests that have waited for an answer at once.
    pub(crate) fn most_waiting(&self) -> usize {
        self.store.0.most_waiting.load(Ordering::SeqCst)
    }

    /// Store `object` as `key` in the bucket `masters`, over the one there.
    pub(crate) fn replace(&self, key: &'static str, object: Object) {
        self.store.objects().insert(("masters", key), object);
    }

    /// Answer no `GET` until what this gives is dropped. One that arrives is
    /// counted, and is answered with the object of the moment it is let go.
    pub(crate) async fn hold(&self) -> OwnedRwLockWriteGuard<()> {
        Arc::clone(&self.store.0.gate).write_owned().await
    }
}

/// Serve `objects` on a local port until the test ends.
///
/// # Errors
///
/// No local port can be bound.
pub(crate) async fn start(objects: Objects) -> io::Result<Endpoint> {
    let store = Store(Arc::new(State {
        objects: Mutex::new(objects),
        unread: AtomicUsize::new(0),
        gets: AtomicUsize::new(0),
        bytes: AtomicUsize::new(0),
        waiting: AtomicUsize::new(0),
        most_waiting: AtomicUsize::new(0),
        gate: Arc::default(),
    }));
    let mut builder = S3ServiceBuilder::new(store.clone());
    builder.set_auth(SimpleAuth::from_single(ACCESS_KEY, SECRET_KEY));
    let service = builder.build();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let connection = service.clone();
            tokio::spawn(async move {
                auto::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(stream), connection)
                    .await
            });
        }
    });
    Ok(Endpoint { address, store })
}
