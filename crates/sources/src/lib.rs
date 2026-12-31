// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Storage backends: where an identifier's master image is read from.
//!
//! [`LocalRoot`] serves masters from a directory, and [`ObjectRoot`] from
//! an object store: an S3-compatible one, Google Cloud Storage or Azure
//! Blob Storage.
//!
//! Resolving an identifier reads no byte of the master. The decoder does,
//! through `Read` and `Seek`: from the open file, or from an
//! [`ObjectMaster`], which fetches the blocks it is asked for and shares
//! them through a [`BlockCache`].

#![doc(test(attr(deny(warnings))))]

extern crate alloc;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use alloc::sync::Arc;
use core::{
    error::Error,
    fmt,
    future::poll_fn,
    hash::{Hash as _, Hasher as _},
    mem,
    num::NonZero,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use std::{
    collections::hash_map::DefaultHasher,
    fs::{self, File},
    io::{self, Cursor, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};

use lru::LruCache;
use object_store::{
    ClientConfigKey, GetOptions, GetRange, GetResult, ObjectMeta, ObjectStore, ObjectStoreExt as _,
    ObjectStoreScheme, RetryConfig,
    aws::{AmazonS3Builder, AmazonS3ConfigKey},
    azure::{AzureConfigKey, MicrosoftAzureBuilder},
    gcp::{GoogleCloudStorageBuilder, GoogleConfigKey},
    path::Path as ObjectPath,
};
use rustls::crypto::ring;
use tokio::{runtime::Handle, time::timeout};

use bytes::Bytes;
use iiif_core::{ident::Identifier, source::SourceError};

#[cfg(unix)]
use self::unix as platform;
#[cfg(windows)]
use self::windows as platform;

/// The failure to resolve or open a local path. A path that names no file
/// is not found, whatever the reason; any other error is the operator's to
/// see.
fn unopened(err: io::Error) -> SourceError {
    let names_no_file = matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::InvalidFilename
    ) || platform::is_loop_of_links(&err);
    if names_no_file {
        SourceError::NotFound
    } else {
        SourceError::Io(err)
    }
}

/// A regular local file, open for a decoder to read.
#[derive(Debug)]
pub struct LocalFile {
    /// The open handle.
    file: File,
    /// Byte length at open time — one half of the source-version pair.
    len: u64,
    /// Modification time in whole seconds since the epoch — one half of
    /// the source-version pair.
    modified_secs: u64,
}

impl LocalFile {
    /// The open handle itself, which a decoder reads.
    #[must_use = "this takes the open file, so dropping the handle closes it"]
    #[inline]
    pub fn into_std_file(self) -> File {
        self.file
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
        let file = platform::open(path).map_err(|err| {
            // No open can hold a unix socket, or a directory on Windows,
            // so there is no handle to ask.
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
            file,
            len,
            modified_secs,
        })
    }

    /// The source-version pair (mtime seconds, byte length) that the `ETag`
    /// definition hashes: cheap, correct, no state.
    #[must_use = "this only pairs what was read at the opening: the file is not asked again"]
    #[inline]
    pub const fn source_version(&self) -> (u64, u64) {
        (self.modified_secs, self.len)
    }
}

/// Whether `segment`, one segment of a path, names a stream of a file on
/// Windows, or a drive: whether it holds a colon.
///
/// `a.tif::$DATA` is there another name of `a.tif`, whatever the form of the
/// path. Elsewhere a colon is a letter like another.
#[must_use = "this only tests the name: a caller refuses the path, or nothing does"]
#[inline]
pub fn names_a_stream(segment: &str) -> bool {
    segment.contains(':')
}

/// Resolves identifiers against a filesystem root.
///
/// [`Identifier`] already guarantees no traversal segments; the canonical
/// containment check here is defense in depth (symlinks inside the tree
/// that point outside it are refused).
///
/// On Windows the canonical root is in the extended form, `\\?\D:\masters`.
/// Under that form Windows gives a device's name (`NUL`), a last dot or
/// space, and `< > " | ? *` no meaning: such a name is a file's or nothing's,
/// and no rule refuses it. A colon keeps its meaning there, so a segment
/// that [`names_a_stream`] is refused.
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
    /// regular file inside the root (including symlink escapes), or on
    /// Windows has a segment that [`names_a_stream`];
    /// [`SourceError::Io`] for other filesystem failures.
    #[inline]
    pub fn resolve(&self, id: &Identifier) -> Result<LocalFile, SourceError> {
        if cfg!(windows) && id.as_path().split('/').any(names_a_stream) {
            return Err(SourceError::NotFound);
        }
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

/// Bytes in a block, the unit a master in an object store is fetched in.
/// The last block of an object is as long as what is left of it.
const BLOCK: usize = 64 * 1024;

/// [`BLOCK`], as a position in an object counts bytes.
#[expect(
    clippy::as_conversions,
    reason = "a small literal, and `u64::try_from` cannot run in a constant."
)]
const BLOCK_BYTES: u64 = BLOCK as u64;

/// Which bytes an object holds, as its store names them in every answer.
#[derive(Debug, PartialEq, Eq, Hash)]
struct ObjectVersion {
    /// The store's tag for the bytes, if it gives one.
    e_tag: Option<String>,
    /// When they were stored.
    modified: SystemTime,
    /// How many there are.
    size: u64,
}

impl From<ObjectMeta> for ObjectVersion {
    fn from(meta: ObjectMeta) -> Self {
        Self {
            e_tag: meta.e_tag,
            modified: meta.last_modified.into(),
            size: meta.size,
        }
    }
}

/// One version of one object: what a block is a block of.
#[derive(Debug, PartialEq, Eq, Hash)]
struct ObjectId {
    /// The root it was resolved in, by the number its [`BlockCache`] gave it.
    root: u64,
    /// Its key in the store.
    path: ObjectPath,
    /// The version the store named when the identifier was resolved.
    version: ObjectVersion,
}

/// A block's object, and its place in that object.
type BlockKey = (Arc<ObjectId>, u64);

/// The blocks of masters read last, held in memory for every object root of
/// a server.
///
/// It has a budget and evicts the block unused for longest. Nothing in it is
/// ever wrong: a block is kept under the version of its object, so one of an
/// older version is not found, and ages out.
#[derive(Debug)]
pub struct BlockCache {
    /// The blocks, or `None` where the budget is less than one.
    blocks: Option<Mutex<LruCache<BlockKey, Bytes>>>,
    /// How many roots have been given a number.
    roots: AtomicU64,
}

impl BlockCache {
    /// A cache that holds at most `budget` bytes of blocks. With less than
    /// one block's worth, 65,536 bytes, it holds none.
    #[must_use = "a cache holds no block until a root that is given it reads one"]
    #[inline]
    pub fn new(budget: u64) -> Self {
        let capacity = usize::try_from(budget / BLOCK_BYTES).unwrap_or(usize::MAX);
        Self {
            blocks: NonZero::new(capacity).map(|most| {
                // `LruCache::new` allocates for a full cache at once.
                let mut blocks = LruCache::unbounded();
                blocks.resize(most);
                Mutex::new(blocks)
            }),
            roots: AtomicU64::new(0),
        }
    }

    /// A number no other root of this cache has.
    fn number_a_root(&self) -> u64 {
        self.roots.fetch_add(1, Ordering::Relaxed)
    }

    /// The blocks, if there is room for any. A thread that panicked with the
    /// lock left them sound: a block is only ever stored whole.
    fn blocks(&self) -> Option<MutexGuard<'_, LruCache<BlockKey, Bytes>>> {
        self.blocks
            .as_ref()
            .map(|blocks| blocks.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The block `key` names, which is then the one used last.
    fn get(&self, key: &BlockKey) -> Option<Bytes> {
        self.blocks()?.get(key).cloned()
    }

    /// Whether the block `key` names is held.
    fn holds(&self, key: &BlockKey) -> bool {
        self.blocks().is_some_and(|blocks| blocks.contains(key))
    }

    /// Whether `count` blocks fit. A run of more is not kept: it would evict
    /// everything, and its own start.
    fn has_room_for(&self, count: u64) -> bool {
        self.blocks().is_some_and(|blocks| {
            usize::try_from(count).is_ok_and(|wanted| wanted <= blocks.cap().get())
        })
    }

    /// Keep `block` as the one `key` names, which is then the one used last.
    fn keep(&self, key: BlockKey, block: Bytes) {
        if let Some(mut blocks) = self.blocks() {
            blocks.put(key, block);
        }
    }
}

/// What `call`, one call to a store with every try it takes, gives before
/// `limit` has passed.
///
/// # Errors
///
/// The call fails, or has not ended by then.
async fn within<T, E>(limit: Duration, call: impl Future<Output = Result<T, E>>) -> Result<T, E>
where
    E: From<io::Error>,
{
    timeout(limit, call).await.unwrap_or_else(|_| {
        let late = format!("the store did not answer within {limit:?}");
        Err(io::Error::new(io::ErrorKind::TimedOut, late).into())
    })
}

/// How an answer that holds a run of blocks is taken apart, in bytes.
#[derive(Debug, Clone, Copy)]
struct Run {
    /// How long the run is, so how long the answer has to be.
    length: usize,
    /// How much of its start is before what the reader asked for.
    before_read: usize,
    /// How much of its start is before the first block to fill.
    before_blocks: usize,
}

/// What is left of `chunk` once the bytes still to be skipped are.
fn unskipped<'chunk>(skip: &mut usize, chunk: &'chunk [u8]) -> &'chunk [u8] {
    let (skipped, rest) = chunk.split_at(chunk.len().min(*skip));
    *skip = skip.saturating_sub(skipped.len());
    rest
}

/// Copy the bytes of `answer` as they arrive: into `buf`, until it is full,
/// and into the block being filled, which goes to `filled` when it is whole
/// or the run ends. Nothing else is held but the chunk that arrived. Gives
/// how much of `buf` was read.
///
/// # Errors
///
/// The answer fails, or is longer or shorter than the run. `buf` holds what
/// had arrived.
async fn receive(
    answer: GetResult,
    run: Run,
    buf: &mut [u8],
    mut filled: impl FnMut(Bytes),
) -> io::Result<usize> {
    let Run {
        length,
        mut before_read,
        mut before_blocks,
    } = run;
    let mut chunks = answer.into_stream();
    let mut left = length;
    let mut read = 0_usize;
    let mut block = Vec::new();
    while let Some(arrived) = poll_fn(|context| chunks.as_mut().poll_next(context)).await {
        let chunk = arrived?;
        left = left.checked_sub(chunk.len()).ok_or_else(|| {
            io::Error::other(format!(
                "the store sent more than the {length} bytes asked for"
            ))
        })?;
        let mut unread = unskipped(&mut before_read, &chunk);
        let free = buf.get_mut(read..).unwrap_or_default();
        read = read.saturating_add(unread.read(free)?);
        let mut unkept = unskipped(&mut before_blocks, &chunk);
        while !unkept.is_empty() {
            if block.is_empty() {
                block.reserve_exact(BLOCK);
            }
            let room = BLOCK.saturating_sub(block.len());
            let (next, later) = unkept.split_at(room.min(unkept.len()));
            block.extend_from_slice(next);
            unkept = later;
            // Only the last block of an object is short, and it ends the run.
            if block.len() == BLOCK || (unkept.is_empty() && left == 0) {
                filled(mem::take(&mut block).into());
            }
        }
    }
    if left > 0 {
        return Err(io::Error::other(format!(
            "the store sent {left} bytes less than the {length} asked for"
        )));
    }
    Ok(read)
}

/// A master in an object store, resolved and not yet read.
///
/// It is read as a file is, through [`Read`] and [`Seek`], by a thread that
/// may block and that is not one of the runtime's own: the blocking pool. It
/// takes the blocks a read spans from its root's [`BlockCache`], and fetches
/// those the cache lacks, from the first to the last, in one request. What
/// arrives is copied into the reader's buffer at once: beside that buffer it
/// holds one block, and one chunk of an answer.
pub struct ObjectMaster {
    /// The store it is in.
    store: Arc<dyn ObjectStore>,
    /// The longest one call to that store may take.
    limit: Duration,
    /// Which bytes it is.
    id: Arc<ObjectId>,
    /// The blocks its root shares.
    cache: Arc<BlockCache>,
    /// The runtime the store's requests run on.
    runtime: Handle,
    /// Where the next read starts.
    position: u64,
    /// The block the last read ended in, and its index. Decoders read a few
    /// bytes at a time, and these need no cache to come from one request.
    held: Option<(u64, Bytes)>,
}

impl fmt::Debug for ObjectMaster {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObjectMaster")
            .field("path", &self.id.path)
            .field("position", &self.position)
            .finish_non_exhaustive()
    }
}

impl ObjectMaster {
    /// The source-version pair for the `ETag`: a hash of the version its
    /// store names, and the byte length.
    #[must_use = "this only computes the pair: the store is not asked again"]
    #[inline]
    pub fn source_version(&self) -> (u64, u64) {
        let mut hasher = DefaultHasher::new();
        self.id.version.hash(&mut hasher);
        (hasher.finish(), self.id.version.size)
    }

    /// The key of the block `index`.
    fn key(&self, index: u64) -> BlockKey {
        (Arc::clone(&self.id), index)
    }

    /// The block `index`, where no request is needed for it.
    fn block(&mut self, index: u64) -> Option<Bytes> {
        if let Some((held, block)) = &self.held
            && *held == index
        {
            return Some(block.clone());
        }
        let block = self.cache.get(&self.key(index))?;
        self.held = Some((index, block.clone()));
        Some(block)
    }

    /// Read into `buf` from the blocks `first` to `last`, fetched in one
    /// request, and keep them. Gives how much was read.
    ///
    /// # Errors
    ///
    /// The store does not answer with them, or answers with bytes of another
    /// version than the one resolved.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "both are indices of blocks of the object, `position` is in \
                  the first, and no sum is past the end of the last."
    )]
    fn fetch(&mut self, first: u64, last: u64, buf: &mut [u8]) -> io::Result<usize> {
        let start = first * BLOCK_BYTES;
        let end = ((last + 1) * BLOCK_BYTES).min(self.id.version.size);
        let kept = self.cache.has_room_for(last - first + 1);
        // Of a run that is not kept, the last block is still held here.
        let mut index = if kept { first } else { last };
        let bytes = |count: u64| usize::try_from(count).map_err(io::Error::other);
        let run = Run {
            length: bytes(end - start)?,
            before_read: bytes(self.position - start)?,
            before_blocks: bytes((index - first) * BLOCK_BYTES)?,
        };
        let id = &self.id;
        let cache = &self.cache;
        let held = &mut self.held;
        *held = None;
        let filled = |block: Bytes| {
            if kept {
                cache.keep((Arc::clone(id), index), block.clone());
            }
            *held = Some((index, block));
            index += 1;
        };
        self.runtime.block_on(within(self.limit, async {
            let options = GetOptions::new().with_range(Some(GetRange::Bounded(start..end)));
            let answer = self.store.get_opts(&id.path, options).await?;
            if ObjectVersion::from(answer.meta.clone()) != id.version {
                return Err(io::Error::other("the master changed while it was read"));
            }
            receive(answer, run, buf, filled).await
        }))
    }
}

impl Read for ObjectMaster {
    /// Read from one block that is at hand, or from one run of blocks that
    /// is fetched.
    #[inline]
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "`position` is below `end`, which is at most the object's \
                  size."
    )]
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let wanted = u64::try_from(buf.len()).unwrap_or(u64::MAX);
        let end = self
            .position
            .saturating_add(wanted)
            .min(self.id.version.size);
        if end <= self.position {
            return Ok(0);
        }
        let first = self.position / BLOCK_BYTES;
        let read = if let Some(block) = self.block(first) {
            let mut bytes = Cursor::new(block);
            bytes.set_position(self.position % BLOCK_BYTES);
            bytes.read(buf)?
        } else {
            let last = (first..=(end - 1) / BLOCK_BYTES)
                .rfind(|index| !self.cache.holds(&self.key(*index)))
                .unwrap_or(first);
            self.fetch(first, last, buf)?
        };
        self.position += u64::try_from(read).map_err(io::Error::other)?;
        Ok(read)
    }
}

impl Seek for ObjectMaster {
    #[inline]
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let position = match pos {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::End(offset) => self.id.version.size.checked_add_signed(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
        };
        self.position = position.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "a seek to before the start or past the largest position",
            )
        })?;
        Ok(self.position)
    }
}

/// A name in an object store: a folder, or an object that may be a master.
///
/// Those of one folder sort in the order of their names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ObjectEntry {
    /// Its key, from the top of the bucket.
    path: ObjectPath,
    /// Whether it is a folder: a prefix that other keys are under.
    is_folder: bool,
}

impl ObjectEntry {
    /// Whether it is a folder, which [`ObjectRoot::list`] lists.
    #[must_use = "this only reads what the entry is, and has no other effect"]
    #[inline]
    pub const fn is_folder(&self) -> bool {
        self.is_folder
    }
}

/// Why [`ObjectRoot::list`] gives nothing of a folder.
#[derive(Debug)]
#[non_exhaustive]
pub enum ListError {
    /// The store cannot be reached, or refuses the listing.
    Io(io::Error),
    /// The folder holds a key that the client has no path for, one with an
    /// empty, `.` or `..` segment, and it then gives none of the others. An
    /// object in it is still found by its own name.
    UnnamedKey(object_store::Error),
}

impl fmt::Display for ListError {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(cause) => cause.fmt(f),
            Self::UnnamedKey(cause) => cause.fmt(f),
        }
    }
}

impl Error for ListError {}

impl From<io::Error> for ListError {
    #[inline]
    fn from(cause: io::Error) -> Self {
        Self::Io(cause)
    }
}

impl From<object_store::Error> for ListError {
    #[inline]
    fn from(cause: object_store::Error) -> Self {
        if matches!(cause, object_store::Error::InvalidPath { source: _ }) {
            Self::UnnamedKey(cause)
        } else {
            Self::Io(cause.into())
        }
    }
}

/// An object-store root: a bucket or container, and the path in it that the
/// masters are under.
pub struct ObjectRoot {
    /// The configured backend; `dyn` because the kind of store is a runtime
    /// choice.
    store: Arc<dyn ObjectStore>,
    /// The path the masters are under, empty when the bucket is the root.
    prefix: ObjectPath,
    /// The longest one call to the store may take.
    limit: Duration,
    /// The blocks this root shares with the others of the server.
    cache: Arc<BlockCache>,
    /// The number that tells its blocks from theirs.
    number: u64,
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
    /// The masters under `prefix` in `store`, their blocks kept in `cache`.
    /// One call to the store fails once it has taken `limit`, its tries and
    /// the body of its answer included.
    #[must_use = "this only sets the root up: the store is not asked for anything yet"]
    #[inline]
    pub fn from_store(
        store: Arc<dyn ObjectStore>,
        prefix: ObjectPath,
        limit: Duration,
        cache: Arc<BlockCache>,
    ) -> Self {
        let number = cache.number_a_root();
        Self {
            store,
            prefix,
            limit,
            cache,
            number,
        }
    }

    /// Open the store `root` is the address of. Credentials and region come
    /// from the environment, which each kind of store reads its own way (the
    /// credential swamp is `object_store`’s job). `s3_endpoint` is where an
    /// S3-compatible service answers, over plain HTTP if it says so; the
    /// other kinds take theirs from the environment. `limit` and `cache` are
    /// as [`Self::from_store`] takes them.
    ///
    /// # Errors
    ///
    /// Fails when `root` is the address of no store this server reads or the
    /// client cannot be constructed.
    #[inline]
    pub fn new(
        root: &str,
        s3_endpoint: Option<&str>,
        limit: Duration,
        cache: Arc<BlockCache>,
    ) -> Result<Self, String> {
        let (kind, prefix) = read_address(root)?;
        init_tls();
        let unbuilt = |err| format!("object store: {err}");
        // The client starts no try once the limit has passed, and gives up on
        // none before.
        let retry = RetryConfig {
            retry_timeout: limit,
            ..RetryConfig::default()
        };
        // Set by its key: `with_client_options` would drop every option that
        // the environment gave.
        let timeout = ClientConfigKey::Timeout;
        let longest = format!("{}s {}ns", limit.as_secs(), limit.subsec_nanos());
        let store: Arc<dyn ObjectStore> = match kind {
            StoreKind::S3 => {
                let mut builder = AmazonS3Builder::from_env()
                    .with_url(root)
                    .with_allow_http(true)
                    .with_retry(retry)
                    .with_config(AmazonS3ConfigKey::Client(timeout), longest);
                if let Some(endpoint) = s3_endpoint {
                    builder = builder.with_endpoint(endpoint);
                }
                Arc::new(builder.build().map_err(unbuilt)?)
            }
            StoreKind::Gcs => Arc::new(
                GoogleCloudStorageBuilder::from_env()
                    .with_url(root)
                    .with_retry(retry)
                    .with_config(GoogleConfigKey::Client(timeout), longest)
                    .build()
                    .map_err(unbuilt)?,
            ),
            StoreKind::Azure => Arc::new(
                MicrosoftAzureBuilder::from_env()
                    .with_url(root)
                    .with_retry(retry)
                    .with_config(AzureConfigKey::Client(timeout), longest)
                    .build()
                    .map_err(unbuilt)?,
            ),
        };
        Ok(Self::from_store(store, prefix, limit, cache))
    }

    /// Find the master for `id`, in one request that fetches none of its
    /// bytes. What it answers with reads them, on the runtime this runs on.
    ///
    /// The decoded identifier is the object's key under the prefix, byte for
    /// byte.
    ///
    /// # Errors
    ///
    /// [`SourceError::NotFound`] for missing objects; [`SourceError::Io`]
    /// for transport failures.
    #[inline]
    pub async fn resolve(&self, id: &Identifier) -> Result<ObjectMaster, SourceError> {
        let name = ObjectPath::parse(id.as_path())
            .ok()
            .ok_or(SourceError::NotFound)?;
        self.find(self.prefix.parts().chain(name.parts()).collect())
            .await
    }

    /// The object whose key is `path`, by one `head`.
    ///
    /// # Errors
    ///
    /// As [`Self::resolve`].
    async fn find(&self, path: ObjectPath) -> Result<ObjectMaster, SourceError> {
        // `object_store` converts its own error, keeping a missing object
        // as `ErrorKind::NotFound`, which `SourceError` reads back.
        let meta = within(self.limit, async {
            self.store.head(&path).await.map_err(io::Error::from)
        })
        .await?;
        Ok(ObjectMaster {
            store: Arc::clone(&self.store),
            limit: self.limit,
            id: Arc::new(ObjectId {
                root: self.number,
                path,
                version: meta.into(),
            }),
            cache: Arc::clone(&self.cache),
            runtime: Handle::current(),
            position: 0,
            held: None,
        })
    }

    /// The root itself, as the folder that its masters are under.
    #[must_use = "this only names the folder: `list` is what asks the store"]
    #[inline]
    pub fn folder(&self) -> ObjectEntry {
        ObjectEntry {
            path: self.prefix.clone(),
            is_folder: true,
        }
    }

    /// The key of `entry` under this root, which is empty for the root
    /// itself.
    #[must_use = "this only writes the key as text: the store is not asked for it"]
    #[inline]
    pub fn key_of(&self, entry: &ObjectEntry) -> String {
        entry
            .path
            .prefix_match(&self.prefix)
            .into_iter()
            .flatten()
            .collect::<ObjectPath>()
            .into()
    }

    /// The folders and the objects directly in `folder`, in name order.
    ///
    /// Where nothing is in it, its name is an object's, if it is any's: that
    /// is then the one entry, and opening it tells.
    ///
    /// # Errors
    ///
    /// As [`ListError`] has them.
    #[inline]
    pub async fn list(&self, folder: &ObjectEntry) -> Result<Vec<ObjectEntry>, ListError> {
        let listed = within(self.limit, async {
            let answer = self.store.list_with_delimiter(Some(&folder.path)).await;
            answer.map_err(ListError::from)
        })
        .await?;
        let folders = listed.common_prefixes.into_iter().map(|path| ObjectEntry {
            path,
            is_folder: true,
        });
        let objects = listed.objects.into_iter().map(|object| ObjectEntry {
            path: object.location,
            is_folder: false,
        });
        let mut entries: Vec<_> = folders.chain(objects).collect();
        if entries.is_empty() && !folder.path.is_root() {
            entries.push(ObjectEntry {
                path: folder.path.clone(),
                is_folder: false,
            });
            return Ok(entries);
        }
        // A folder made by hand is an empty object of the folder's own name.
        entries.retain(|entry| entry.path != folder.path);
        entries.sort_unstable();
        Ok(entries)
    }

    /// The object `entry`, found as [`Self::resolve`] finds one.
    ///
    /// # Errors
    ///
    /// As [`Self::resolve`].
    #[inline]
    pub async fn open(&self, entry: &ObjectEntry) -> Result<ObjectMaster, SourceError> {
        self.find(entry.path.clone()).await
    }
}

#[cfg(test)]
mod tests {
    use core::iter;
    use std::{panic, thread};

    use futures_util::{StreamExt as _, stream};
    use object_store::{Attributes, Extensions, GetResultPayload};

    use super::*;

    /// The object `name`, of the version that `e_tag` names.
    fn object(name: &str, e_tag: &str) -> Arc<ObjectId> {
        Arc::new(ObjectId {
            root: 0,
            path: ObjectPath::parse(name).expect("a path"),
            version: ObjectVersion {
                e_tag: Some(e_tag.to_owned()),
                modified: UNIX_EPOCH,
                size: 0,
            },
        })
    }

    /// Which of the first `count` blocks of `id` are in `cache`.
    fn held(cache: &BlockCache, id: &Arc<ObjectId>, count: u64) -> Vec<u64> {
        (0..count)
            .filter(|index| cache.holds(&(Arc::clone(id), *index)))
            .collect()
    }

    /// Keep the blocks `indices` of `id` in `cache`, each holding its index.
    fn keep(cache: &BlockCache, id: &Arc<ObjectId>, indices: &[u8]) {
        for index in indices {
            let block = Bytes::copy_from_slice(&[*index]);
            cache.keep((Arc::clone(id), u64::from(*index)), block);
        }
    }

    #[test]
    fn a_cache_holds_as_many_blocks_as_its_budget_pays_for() {
        for (budget, capacity) in [
            (0, None),
            (BLOCK_BYTES - 1, None),
            (BLOCK_BYTES, Some(1)),
            (3 * BLOCK_BYTES - 1, Some(2)),
            (u64::MAX, usize::try_from(u64::MAX / BLOCK_BYTES).ok()),
        ] {
            let cache = BlockCache::new(budget);
            let most = cache.blocks().map(|blocks| blocks.cap().get());
            assert_eq!(most, capacity, "{budget}");
        }
    }

    #[test]
    fn the_block_unused_for_longest_is_evicted() {
        let cache = BlockCache::new(2 * BLOCK_BYTES);
        let id = object("a.tif", "a");
        keep(&cache, &id, &[0, 1]);
        assert_eq!(held(&cache, &id, 9), [0, 1]);
        assert_eq!(
            cache.get(&(Arc::clone(&id), 0)),
            Some(Bytes::from_static(&[0]))
        );
        keep(&cache, &id, &[5]);
        assert_eq!(held(&cache, &id, 9), [0, 5]);
    }

    #[test]
    fn a_run_fits_where_all_of_it_does() {
        let cache = BlockCache::new(2 * BLOCK_BYTES);
        assert_eq!(
            [1, 2, 3].map(|run| cache.has_room_for(run)),
            [true, true, false]
        );
        assert!(!BlockCache::new(0).has_room_for(1));
    }

    #[test]
    fn a_block_is_found_under_its_own_object_alone() {
        let cache = BlockCache::new(8 * BLOCK_BYTES);
        let id = object("a.tif", "a");
        keep(&cache, &id, &[0]);
        // The same object, resolved again.
        assert_eq!(held(&cache, &object("a.tif", "a"), 1), [0]);
        let version = || ObjectVersion {
            e_tag: Some("a".to_owned()),
            modified: UNIX_EPOCH,
            size: 0,
        };
        let later = UNIX_EPOCH + Duration::from_secs(1);
        for (what, root, path, changed) in [
            ("a root", 1, "a.tif", version()),
            ("a key", 0, "b.tif", version()),
            (
                "a tag",
                0,
                "a.tif",
                ObjectVersion {
                    e_tag: None,
                    ..version()
                },
            ),
            (
                "a time",
                0,
                "a.tif",
                ObjectVersion {
                    modified: later,
                    ..version()
                },
            ),
            (
                "a size",
                0,
                "a.tif",
                ObjectVersion {
                    size: 1,
                    ..version()
                },
            ),
        ] {
            let other = Arc::new(ObjectId {
                root,
                path: ObjectPath::parse(path).expect("a path"),
                version: changed,
            });
            assert_eq!(held(&cache, &other, 1), [0; 0], "another {what}");
        }
    }

    #[test]
    fn each_root_of_a_cache_has_its_own_number() {
        let cache = BlockCache::new(0);
        assert_ne!(cache.number_a_root(), cache.number_a_root());
    }

    #[test]
    fn a_cache_outlives_a_thread_that_panicked_with_it() {
        let cache = BlockCache::new(BLOCK_BYTES);
        let id = object("a.tif", "a");
        keep(&cache, &id, &[0]);
        thread::scope(|scope| {
            let panicked = scope.spawn(|| {
                let _blocks = cache.blocks();
                panic::resume_unwind(Box::new("with the lock held"));
            });
            assert!(panicked.join().is_err());
        });
        assert_eq!(held(&cache, &id, 1), [0]);
    }

    /// An answer whose body arrives as `chunks`.
    fn answer(chunks: Vec<object_store::Result<Bytes>>) -> GetResult {
        GetResult {
            payload: GetResultPayload::Stream(stream::iter(chunks).boxed()),
            meta: ObjectMeta {
                location: ObjectPath::default(),
                last_modified: UNIX_EPOCH.into(),
                size: 0,
                e_tag: None,
                version: None,
            },
            range: 0..0,
            attributes: Attributes::default(),
            extensions: Extensions::default(),
        }
    }

    /// What [`receive`] makes of `chunks` for `run`: how it ends, what is then
    /// in a buffer of 18 dots, and the blocks it filled.
    async fn received(
        chunks: Vec<object_store::Result<Bytes>>,
        run: Run,
    ) -> (Result<usize, String>, String, Vec<Bytes>) {
        let mut buf = *b"..................";
        let mut blocks = Vec::new();
        let read = receive(answer(chunks), run, &mut buf, |block| blocks.push(block))
            .await
            .map_err(|err| err.to_string());
        (read, String::from_utf8_lossy(&buf).into_owned(), blocks)
    }

    /// A run of `length` bytes that is read, and filled, from its start.
    const fn whole_run(length: usize) -> Run {
        Run {
            length,
            before_read: 0,
            before_blocks: 0,
        }
    }

    #[tokio::test]
    async fn a_read_keeps_what_arrived_before_the_answer_failed() {
        let cut = object_store::Error::Generic {
            store: "test",
            source: "the line is cut".into(),
        };
        let said = cut.to_string();
        let chunks = vec![
            Ok(Bytes::from_static(b"first ")),
            Ok(Bytes::from_static(b"second")),
            Err(cut),
        ];
        assert_eq!(
            received(chunks, whole_run(18)).await,
            (Err(said), "first second......".to_owned(), Vec::new())
        );
    }

    #[tokio::test]
    async fn an_answer_that_is_not_as_long_as_its_range_is_an_error() {
        let chunks = || {
            vec![
                Ok(Bytes::from_static(b"first ")),
                Ok(Bytes::from_static(b"second")),
            ]
        };
        for (length, message) in [
            (11, "the store sent more than the 11 bytes asked for"),
            (13, "the store sent 1 bytes less than the 13 asked for"),
        ] {
            let (read, _, blocks) = received(chunks(), whole_run(length)).await;
            assert_eq!(read, Err(message.to_owned()));
            assert!(blocks.is_empty(), "{length}: {blocks:?}");
        }
        assert_eq!(
            received(chunks(), whole_run(12)).await,
            (
                Ok(12),
                "first second......".to_owned(),
                vec![Bytes::from_static(b"first second")]
            )
        );
    }

    #[tokio::test]
    async fn an_answer_is_cut_into_blocks_wherever_its_chunks_end() {
        // Two whole blocks and a short one, each filled with its own letter.
        let run: Bytes = [(b'a', BLOCK), (b'b', BLOCK), (b'c', 3)]
            .into_iter()
            .flat_map(|(letter, count)| iter::repeat_n(letter, count))
            .collect();
        for size in [1_000, BLOCK - 1, BLOCK, BLOCK + 1, run.len()] {
            let chunks = || run.chunks(size).map(|chunk| Ok(run.slice_ref(chunk)));
            let (read, buf, blocks) = received(
                chunks().collect(),
                Run {
                    before_read: BLOCK - 2,
                    ..whole_run(run.len())
                },
            )
            .await;
            assert_eq!(read, Ok(18), "{size}");
            assert_eq!(buf, "aabbbbbbbbbbbbbbbb", "{size}");
            assert!(
                blocks
                    == [
                        run.slice(..BLOCK),
                        run.slice(BLOCK..2 * BLOCK),
                        "ccc".into()
                    ],
                "{size}: the blocks differ"
            );
            // Only its last block is filled, and the read ends with the run.
            let last = Run {
                length: run.len(),
                before_read: 2 * BLOCK + 1,
                before_blocks: 2 * BLOCK,
            };
            assert_eq!(
                received(chunks().collect(), last).await,
                (Ok(2), "cc................".to_owned(), vec!["ccc".into()]),
                "{size}"
            );
        }
    }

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
                ObjectRoot::new(root, None, Duration::MAX, Arc::new(BlockCache::new(0)))
                    .map(|_| ()),
                Err(message.to_owned()),
                "{root}"
            );
        }
    }

    #[test]
    fn the_client_of_each_kind_of_store_has_the_limit() {
        // More than the 30 seconds that the library gives one try.
        let limit = Duration::from_millis(45_500);
        for root in [
            "s3://b/p",
            "gs://b/p",
            "https://account.blob.core.windows.net/c/p",
        ] {
            let opened = ObjectRoot::new(root, None, limit, Arc::new(BlockCache::new(0)))
                .expect("the client is built");
            assert_eq!(opened.limit, limit, "{root}");
            let client = format!("{:?}", opened.store);
            for setting in [
                "retry_timeout: 45.5s",
                " timeout: Some(Deferred(\"45s 500000000ns\"))",
            ] {
                assert!(client.contains(setting), "{root}: {client}");
            }
        }
    }

    #[test]
    fn a_colon_alone_names_a_stream() {
        for segment in ["a.tif:stream", "C:x", "a::$DATA"] {
            assert!(names_a_stream(segment), "{segment}");
        }
        for segment in ["NUL", "a.tif.", "a?.tif"] {
            assert!(!names_a_stream(segment), "{segment}");
        }
    }

    #[test]
    fn a_root_without_an_address_is_a_directory() {
        for root in ["images", "/srv/images", "./s3:/b"] {
            assert_eq!(store_kind(root), Ok(None), "{root}");
        }
    }
}
