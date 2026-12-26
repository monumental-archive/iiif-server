// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Storage backends: where an identifier's master image is read from.
//!
//! [`LocalRoot`] serves masters from a directory, and [`ObjectRoot`] from
//! an object store: an S3-compatible one, Google Cloud Storage or Azure
//! Blob Storage.

#![doc(test(attr(deny(warnings))))]

extern crate alloc;

pub mod windows;

use alloc::sync::Arc;
use core::fmt;
use std::{
    collections::hash_map::DefaultHasher,
    fs::{self, File},
    io,
    os::unix::fs::{FileExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use object_store::{
    ObjectStore, ObjectStoreScheme, aws::AmazonS3Builder, azure::MicrosoftAzureBuilder,
    gcp::GoogleCloudStorageBuilder, path::Path as ObjectPath,
};
use rustls::crypto::ring;
use tokio::task;

use bytes::Bytes;
use iiif_core::{
    ident::Identifier,
    source::{BoxFuture, ByteRangeSource, SourceError},
};

/// The failure to resolve or open a local path. A path that names no file
/// is not found, whatever the reason; any other error is the operator's to
/// see.
fn unopened(err: io::Error) -> SourceError {
    let names_no_file = matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::InvalidFilename
    )
        // A loop of links, which stable Rust names by no kind.
        || err.raw_os_error() == Some(libc::ELOOP);
    if names_no_file {
        SourceError::NotFound
    } else {
        SourceError::Io(err)
    }
}

/// A regular local file opened for ranged reads. Reads happen on the
/// blocking thread pool and are positional, so none moves the shared
/// handle's cursor.
#[derive(Debug)]
pub struct LocalFile {
    /// The open handle, shared with the reads in flight.
    file: Arc<File>,
    /// Byte length at open time — one half of the source-version pair.
    len: u64,
    /// Modification time in whole seconds since the epoch — one half of
    /// the source-version pair.
    modified_secs: u64,
}

impl LocalFile {
    /// Surrender a plain `std::fs::File` for the sync decoder bridge.
    /// Falls back to `try_clone` when other handles are still alive.
    ///
    /// # Errors
    ///
    /// Propagates the `try_clone` failure in the shared-handle case.
    #[inline]
    pub fn into_std_file(self) -> io::Result<File> {
        match Arc::try_unwrap(self.file) {
            Ok(file) => Ok(file),
            Err(shared) => shared.try_clone(),
        }
    }

    /// Open `path`, which is a master only if it is a regular file.
    ///
    /// The open does not wait, as one of a named pipe otherwise would for a
    /// writer. The open handle is asked what it is, and not the path, so
    /// nothing can change between the question and the open. The path is
    /// asked only when the open failed.
    ///
    /// # Errors
    ///
    /// [`SourceError::NotFound`] when the path names no regular file;
    /// [`SourceError::Io`] for any other open/stat failure.
    #[inline]
    pub fn open(path: &Path) -> Result<Self, SourceError> {
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
            .map_err(|err| {
                // No open can hold a unix socket, so there is no handle to
                // ask.
                if fs::metadata(path).is_ok_and(|named| !named.is_file()) {
                    SourceError::NotFound
                } else {
                    unopened(err)
                }
            })?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(SourceError::NotFound);
        }
        let len = metadata.len();
        let modified_secs = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_secs());
        Ok(Self {
            file: Arc::new(file),
            len,
            modified_secs,
        })
    }

    /// The source-version pair (mtime seconds, byte length) that the `ETag`
    /// definition hashes: cheap, correct, no state.
    #[must_use]
    #[inline]
    pub const fn source_version(&self) -> (u64, u64) {
        (self.modified_secs, self.len)
    }
}

impl ByteRangeSource for LocalFile {
    #[inline]
    fn read_range(&self, offset: u64, len: u64) -> BoxFuture<'_, Result<Bytes, SourceError>> {
        let file = Arc::clone(&self.file);
        let source_len = self.len;
        Box::pin(async move {
            let within = offset.checked_add(len).filter(|&end| end <= source_len);
            let Some(size) = within.and_then(|_| usize::try_from(len).ok()) else {
                return Err(SourceError::OutOfRange {
                    offset,
                    len,
                    source_len,
                });
            };
            let join = task::spawn_blocking(move || {
                let mut buf = vec![0_u8; size];
                // A short read is an error: the range was inside the file
                // when it opened, so the master was changed or truncated
                // under us.
                file.read_exact_at(&mut buf, offset)?;
                Ok::<_, io::Error>(Bytes::from(buf))
            })
            .await;
            match join {
                Ok(Ok(bytes)) => Ok(bytes),
                Ok(Err(err)) => Err(SourceError::from(err)),
                Err(err) => Err(SourceError::Io(io::Error::other(err))),
            }
        })
    }

    #[inline]
    fn length(&self) -> BoxFuture<'_, Result<u64, SourceError>> {
        let len = self.len;
        Box::pin(async move { Ok(len) })
    }
}

/// Resolves identifiers against a filesystem root.
///
/// [`Identifier`] already guarantees no traversal segments; the canonical
/// containment check here is defense in depth (symlinks inside the tree
/// that point outside it are refused).
#[derive(Debug)]
pub struct LocalRoot {
    /// The canonicalised image root every resolved path must stay inside.
    root: PathBuf,
}

impl LocalRoot {
    /// # Errors
    ///
    /// Fails when the root does not exist or cannot be canonicalized.
    #[inline]
    pub fn new(root: &Path) -> io::Result<Self> {
        Ok(Self {
            root: root.canonicalize()?,
        })
    }

    /// # Errors
    ///
    /// [`SourceError::NotFound`] when the identifier does not resolve to a
    /// regular file inside the root (including symlink escapes);
    /// [`SourceError::Io`] for other filesystem failures.
    #[inline]
    pub fn resolve(&self, id: &Identifier) -> Result<LocalFile, SourceError> {
        let path = self.root.join(id.as_path());
        let canonical = path.canonicalize().map_err(unopened)?;
        if !canonical.starts_with(&self.root) {
            return Err(SourceError::NotFound);
        }
        LocalFile::open(&canonical)
    }
}

/// Install the process-wide TLS crypto provider (ring), required before any
/// HTTPS object-store client is built.
///
/// Idempotent; the explicit call keeps the provider choice visible (see the
/// Cargo.toml note and docs/spikes/objstore-minio.md).
#[inline]
pub fn init_tls() {
    // `Err` means a provider is already installed, by an earlier call.
    #[expect(
        deprecated,
        reason = "ring is the provider installed; what follows its removal from \
                  rustls 0.24 is #381."
    )]
    drop(ring::default_provider().install_default());
}

/// The kinds of object store a root can be in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StoreKind {
    /// Amazon S3, or a service that speaks its protocol.
    S3,
    /// Google Cloud Storage.
    Gcs,
    /// Azure Blob Storage.
    Azure,
}

/// The kind of store `root` is in, or `None` for a local directory. A root
/// that holds `://` is in a store.
///
/// # Errors
///
/// `root` is the address of no object store this server reads.
#[inline]
pub fn store_kind(root: &str) -> Result<Option<StoreKind>, String> {
    root.contains("://")
        .then(|| read_address(root).map(|(kind, _)| kind))
        .transpose()
}

/// Read the address `root` into the kind of store it names and the path
/// inside that store.
///
/// # Errors
///
/// `root` is not an address, or not one of an object store this server
/// reads.
fn read_address(root: &str) -> Result<(StoreKind, ObjectPath), String> {
    let url = root.parse().map_err(|err| format!("{root}: {err}"))?;
    let (scheme, prefix) =
        ObjectStoreScheme::parse(&url).map_err(|err| format!("{root}: {err}"))?;
    let kind = match scheme {
        ObjectStoreScheme::AmazonS3 => StoreKind::S3,
        ObjectStoreScheme::GoogleCloudStorage => StoreKind::Gcs,
        ObjectStoreScheme::MicrosoftAzure => StoreKind::Azure,
        ObjectStoreScheme::Local | ObjectStoreScheme::Memory | ObjectStoreScheme::Http | _ => {
            return Err(format!("not an object store this server reads: {root}"));
        }
    };
    Ok((kind, prefix))
}

/// An object-store root: a bucket or container, and the path in it that the
/// masters are under.
///
/// Masters are fetched whole — the design spec's acknowledged model for JP2
/// (`&[u8]` input).
pub struct ObjectRoot {
    /// The configured backend; `dyn` because the kind of store is a runtime
    /// choice.
    store: Arc<dyn ObjectStore>,
    /// The path the masters are under, empty when the bucket is the root.
    prefix: ObjectPath,
}

impl fmt::Debug for ObjectRoot {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObjectRoot")
            .field("prefix", &self.prefix)
            .finish_non_exhaustive()
    }
}

impl ObjectRoot {
    /// The masters under `prefix` in `store`.
    #[must_use]
    #[inline]
    pub const fn from_store(store: Arc<dyn ObjectStore>, prefix: ObjectPath) -> Self {
        Self { store, prefix }
    }

    /// Open the store `root` is the address of. Credentials and region come
    /// from the environment, which each kind of store reads its own way (the
    /// credential swamp is `object_store`’s job). `s3_endpoint` is where an
    /// S3-compatible service answers, over plain HTTP if it says so; the
    /// other kinds take theirs from the environment.
    ///
    /// # Errors
    ///
    /// Fails when `root` is the address of no store this server reads or the
    /// client cannot be constructed.
    #[inline]
    pub fn new(root: &str, s3_endpoint: Option<&str>) -> Result<Self, String> {
        let (kind, prefix) = read_address(root)?;
        init_tls();
        let unbuilt = |err| format!("object store: {err}");
        let store: Arc<dyn ObjectStore> = match kind {
            StoreKind::S3 => {
                let mut builder = AmazonS3Builder::from_env()
                    .with_url(root)
                    .with_allow_http(true);
                if let Some(endpoint) = s3_endpoint {
                    builder = builder.with_endpoint(endpoint);
                }
                Arc::new(builder.build().map_err(unbuilt)?)
            }
            StoreKind::Gcs => Arc::new(
                GoogleCloudStorageBuilder::from_env()
                    .with_url(root)
                    .build()
                    .map_err(unbuilt)?,
            ),
            StoreKind::Azure => Arc::new(
                MicrosoftAzureBuilder::from_env()
                    .with_url(root)
                    .build()
                    .map_err(unbuilt)?,
            ),
        };
        Ok(Self::from_store(store, prefix))
    }

    /// Fetch the master for `id` whole, returning its bytes and the
    /// source-version pair for the `ETag` (store `ETag` hashed + length).
    /// The decoded identifier is the object's key under the prefix, byte for
    /// byte.
    ///
    /// # Errors
    ///
    /// [`SourceError::NotFound`] for missing objects; [`SourceError::Io`]
    /// for transport failures.
    #[inline]
    pub async fn resolve(&self, id: &Identifier) -> Result<(Bytes, (u64, u64)), SourceError> {
        use object_store::ObjectStoreExt as _;
        let name = ObjectPath::parse(id.as_path())
            .ok()
            .ok_or(SourceError::NotFound)?;
        let path = self.prefix.parts().chain(name.parts()).collect();
        // `object_store` converts its own error, keeping a missing object
        // as `ErrorKind::NotFound`, which `SourceError` reads back.
        let result = self.store.get(&path).await.map_err(io::Error::from)?;
        let meta = result.meta.clone();
        let bytes = result
            .bytes()
            .await
            .map_err(|err| SourceError::Io(io::Error::other(err)))?;
        let version_hash = {
            use core::hash::{Hash as _, Hasher as _};
            let mut hasher = DefaultHasher::new();
            meta.e_tag.hash(&mut hasher);
            meta.last_modified.timestamp().hash(&mut hasher);
            hasher.finish()
        };
        Ok((bytes, (version_hash, meta.size)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_root_is_read_by_its_scheme() {
        for (root, kind, prefix) in [
            ("s3://b/p", StoreKind::S3, "p"),
            ("s3://b", StoreKind::S3, ""),
            ("s3://b/p/q/", StoreKind::S3, "p/q"),
            ("s3://b/p~q", StoreKind::S3, "p~q"),
            ("gs://b/p", StoreKind::Gcs, "p"),
            ("az://c/p", StoreKind::Azure, "p"),
            (
                "https://account.blob.core.windows.net/c/p",
                StoreKind::Azure,
                "p",
            ),
        ] {
            assert_eq!(
                read_address(root),
                Ok((kind, ObjectPath::parse(prefix).expect("a path"))),
                "{root}"
            );
            assert_eq!(store_kind(root), Ok(Some(kind)), "{root}");
        }
        for (root, message) in [
            (
                "file:///x",
                "not an object store this server reads: file:///x",
            ),
            (
                "memory:///x",
                "not an object store this server reads: memory:///x",
            ),
            (
                "http://host/x",
                "not an object store this server reads: http://host/x",
            ),
            (
                "ftp://x/y",
                "ftp://x/y: Unable to recognise URL \"ftp://x/y\"",
            ),
            ("s3://", "s3://: Unable to recognise URL \"s3://\""),
            (
                "s3://b/a//",
                "s3://b/a//: Path \"/a//\" contained empty path segment",
            ),
            ("://b", "://b: relative URL without a base"),
        ] {
            assert_eq!(store_kind(root), Err(message.to_owned()), "{root}");
            assert_eq!(
                ObjectRoot::new(root, None).map(|_| ()),
                Err(message.to_owned()),
                "{root}"
            );
        }
    }

    #[test]
    fn a_root_without_an_address_is_a_directory() {
        for root in ["images", "/srv/images", "./s3:/b"] {
            assert_eq!(store_kind(root), Ok(None), "{root}");
        }
    }
}
