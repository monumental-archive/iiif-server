// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! An S3 endpoint served in the test's own process: real sockets, checked
//! signatures and the S3 protocol, no network.

use core::{net::SocketAddr, time::Duration};
use std::{collections::HashMap, io, time::UNIX_EPOCH};

use bytes::Bytes;
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    server::conn::auto,
};
use s3s::{
    S3, S3Request, S3Response, S3Result,
    auth::SimpleAuth,
    dto::{ETag, GetObjectInput, GetObjectOutput, StreamingBlob},
    s3_error,
    service::S3ServiceBuilder,
};
use tokio::net::TcpListener;

/// The access key the endpoint accepts.
pub(crate) const ACCESS_KEY: &str = "test-access-key";
/// The secret its requests are signed with.
pub(crate) const SECRET_KEY: &str = "test-secret-key";

/// One stored object.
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
}

/// Objects by bucket and key.
pub(crate) type Objects = HashMap<(&'static str, &'static str), Object>;

struct Store(Objects);

#[expect(
    clippy::missing_trait_methods,
    reason = "this store answers the one S3 operation `iiif-sources` \
              sends. The trait has a method for each of the others, and its \
              own default is the answer wanted here: `NotImplemented`."
)]
#[async_trait::async_trait]
impl S3 for Store {
    async fn get_object(
        &self,
        request: S3Request<GetObjectInput>,
    ) -> S3Result<S3Response<GetObjectOutput>> {
        let object = self
            .0
            .get(&(request.input.bucket.as_str(), request.input.key.as_str()))
            .ok_or_else(|| s3_error!(NoSuchKey))?;
        let modified = UNIX_EPOCH.checked_add(Duration::from_secs(object.modified));
        Ok(S3Response::new(GetObjectOutput {
            body: Some(StreamingBlob::from(object.bytes.clone())),
            content_length: i64::try_from(object.bytes.len()).ok(),
            e_tag: Some(ETag::Strong(object.etag.to_owned())),
            last_modified: modified.map(Into::into),
            ..GetObjectOutput::default()
        }))
    }
}

/// Serve `objects` on a local port until the test ends.
///
/// # Errors
///
/// No local port can be bound.
pub(crate) async fn start(objects: Objects) -> io::Result<SocketAddr> {
    let mut builder = S3ServiceBuilder::new(Store(objects));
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
    Ok(address)
}
