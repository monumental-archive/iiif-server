// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The local-filesystem backend, against files on disk.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

use core::{error::Error, time::Duration};
use std::{
    fs::{self, File},
    io::{self, Read as _},
    os::unix::{
        fs::{PermissionsExt as _, symlink},
        net::UnixListener,
    },
    process::Command,
    time::UNIX_EPOCH,
};

use iiif_core::{
    ident::Identifier,
    source::{ByteRangeSource as _, SourceError},
};
use iiif_sources::{LocalFile, LocalRoot};
use tempfile::TempDir;

/// The bytes of every master these tests write.
const MASTER: &[u8] = b"0123456789";

/// A directory holding one master, `collection/master.tif`, and the root
/// that serves it.
///
/// # Errors
///
/// The directory or the master cannot be written.
fn served() -> io::Result<(TempDir, LocalRoot)> {
    let dir = TempDir::new()?;
    fs::create_dir_all(dir.path().join("collection"))?;
    fs::write(dir.path().join("collection/master.tif"), MASTER)?;
    let root = LocalRoot::new(dir.path())?;
    Ok((dir, root))
}

/// Resolve the identifier `id`, written as it is in a URL.
///
/// # Errors
///
/// The identifier is refused, or does not resolve.
fn resolve(root: &LocalRoot, id: &str) -> Result<LocalFile, Box<dyn Error>> {
    Ok(root.resolve(&Identifier::decode(id)?)?)
}

/// Whether resolving `id` says it names nothing in this source.
fn is_not_found(root: &LocalRoot, id: &str) -> bool {
    resolve(root, id)
        .is_err_and(|refused| matches!(refused.downcast_ref(), Some(SourceError::NotFound)))
}

#[test]
fn an_existing_identifier_resolves_to_its_file() {
    let (_dir, root) = served().expect("the master is written");
    let file = resolve(&root, "collection%2Fmaster.tif").expect("the master resolves");
    let mut bytes = Vec::new();
    file.into_std_file()
        .expect("the handle is surrendered")
        .read_to_end(&mut bytes)
        .expect("the master reads");
    assert_eq!(bytes, MASTER);
}

#[test]
fn a_missing_identifier_is_not_found() {
    let (_dir, root) = served().expect("the master is written");
    assert!(is_not_found(&root, "collection%2Fmissing.tif"));
}

#[test]
fn a_link_that_leaves_the_root_is_not_found() {
    let (dir, root) = served().expect("the master is written");
    let outside = TempDir::new().expect("a directory outside the root");
    let secret = outside.path().join("secret.tif");
    fs::write(&secret, MASTER).expect("the outside file is written");
    symlink(&secret, dir.path().join("escape.tif")).expect("the link is made");
    assert!(is_not_found(&root, "escape.tif"));
}

#[test]
fn a_name_that_is_no_regular_file_is_not_found() {
    let (dir, root) = served().expect("the master is written");
    let made = Command::new("mkfifo")
        .arg(dir.path().join("pipe"))
        .status()
        .expect("mkfifo runs");
    assert!(made.success(), "mkfifo: {made}");
    let _listener = UnixListener::bind(dir.path().join("socket")).expect("the socket is bound");
    symlink("there", dir.path().join("here")).expect("the link is made");
    symlink("here", dir.path().join("there")).expect("the link is made");
    let too_long = "a".repeat(300);
    for id in [
        "collection",
        "pipe",
        "socket",
        "collection%2Fmaster.tif%2Fx",
        &too_long,
        "here",
    ] {
        assert!(is_not_found(&root, id), "{id}");
    }
}

/// Permissions are what makes the master unreadable, so this holds for any
/// user but root.
#[test]
fn a_file_the_server_may_not_read_is_an_io_error() {
    let (dir, root) = served().expect("the master is written");
    fs::set_permissions(
        dir.path().join("collection/master.tif"),
        fs::Permissions::from_mode(0o000),
    )
    .expect("a mode of none");
    let refused = resolve(&root, "collection%2Fmaster.tif").expect_err("the master is unreadable");
    assert!(
        matches!(
            refused.downcast_ref(),
            Some(SourceError::Io(err)) if err.kind() == io::ErrorKind::PermissionDenied
        ),
        "{refused:?}"
    );
}

#[test]
fn a_root_that_does_not_exist_is_refused() {
    let dir = TempDir::new().expect("a directory");
    let refused = LocalRoot::new(&dir.path().join("missing")).expect_err("no such root");
    assert_eq!(refused.kind(), io::ErrorKind::NotFound);
}

#[tokio::test]
async fn ranges_inside_the_file_read_exactly() {
    let (_dir, root) = served().expect("the master is written");
    let file = resolve(&root, "collection%2Fmaster.tif").expect("the master resolves");
    assert_eq!(file.length().await.expect("the length is known"), 10);
    for (offset, len, expected) in [
        (0, 4, b"0123".as_slice()),
        (6, 4, b"6789".as_slice()),
        (0, 10, MASTER),
        (10, 0, b"".as_slice()),
    ] {
        let read = file
            .read_range(offset, len)
            .await
            .expect("the range is inside the file");
        assert_eq!(read, expected, "{offset}+{len}");
    }
}

#[tokio::test]
async fn ranges_past_the_end_are_out_of_range() {
    let (_dir, root) = served().expect("the master is written");
    let file = resolve(&root, "collection%2Fmaster.tif").expect("the master resolves");
    for (offset, len) in [(6, 5), (11, 0), (20, 1), (u64::MAX, 1)] {
        let refused = file
            .read_range(offset, len)
            .await
            .expect_err("the range leaves the file");
        assert_eq!(
            refused.to_string(),
            format!("range {offset}+{len} out of bounds for source of 10 bytes")
        );
    }
}

#[tokio::test]
async fn a_master_cut_short_after_it_opened_is_an_io_error() {
    let (dir, root) = served().expect("the master is written");
    let file = resolve(&root, "collection%2Fmaster.tif").expect("the master resolves");
    File::options()
        .write(true)
        .open(dir.path().join("collection/master.tif"))
        .and_then(|master| master.set_len(3))
        .expect("the master is cut short");
    let refused = file
        .read_range(0, 10)
        .await
        .expect_err("the bytes are gone");
    assert!(
        matches!(&refused, SourceError::Io(err) if err.kind() == io::ErrorKind::UnexpectedEof),
        "{refused:?}"
    );
}

#[test]
fn the_source_version_follows_the_file() {
    let (dir, root) = served().expect("the master is written");
    let path = dir.path().join("collection/master.tif");
    for (bytes, seconds) in [(MASTER, 1_000), (MASTER, 2_000), (b"012".as_slice(), 2_000)] {
        fs::write(&path, bytes).expect("the master is written");
        File::options()
            .write(true)
            .open(&path)
            .and_then(|master| master.set_modified(UNIX_EPOCH + Duration::from_secs(seconds)))
            .expect("the modification time is set");
        let file = resolve(&root, "collection%2Fmaster.tif").expect("the master resolves");
        let len = u64::try_from(bytes.len()).expect("a length");
        assert_eq!(file.source_version(), (seconds, len));
    }
}
