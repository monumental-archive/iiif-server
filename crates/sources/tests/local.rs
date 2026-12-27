// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The local-filesystem backend, against files on disk.

use core::{error::Error, time::Duration};
use std::{
    fs::{self, File},
    io::{self, Read as _},
    time::UNIX_EPOCH,
};
#[cfg(unix)]
use std::{
    os::unix::{fs::PermissionsExt as _, net::UnixListener},
    process::Command,
};

use iiif_core::{ident::Identifier, source::SourceError};
use iiif_harness::link;
#[cfg(unix)]
use iiif_harness::output;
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
    link(&secret, &dir.path().join("escape.tif")).expect("the link is made");
    assert!(is_not_found(&root, "escape.tif"));
}

#[test]
fn a_name_that_is_no_regular_file_is_not_found() {
    let (dir, root) = served().expect("the master is written");
    link("there", &dir.path().join("here")).expect("the link is made");
    link("here", &dir.path().join("there")).expect("the link is made");
    let too_long = "a".repeat(300);
    for id in [
        "collection",
        "collection%2Fmaster.tif%2Fx",
        &too_long,
        "here",
    ] {
        assert!(is_not_found(&root, id), "{id}");
    }
}

/// Windows has neither in a directory.
#[cfg(unix)]
#[test]
fn a_pipe_and_a_socket_are_not_found() {
    let (dir, root) = served().expect("the master is written");
    let made = output(Command::new("mkfifo").arg(dir.path().join("pipe"))).expect("mkfifo runs");
    assert!(made.status.success(), "{made:?}");
    let _listener = UnixListener::bind(dir.path().join("socket")).expect("the socket is bound");
    for id in ["pipe", "socket"] {
        assert!(is_not_found(&root, id), "{id}");
    }
}

/// Each is another name of a master the root has: the stream a file is, and
/// the one a directory is.
#[cfg(windows)]
#[test]
fn a_name_with_a_colon_names_no_master() {
    let (dir, root) = served().expect("the master is written");
    fs::write(dir.path().join("a.tif"), MASTER).expect("the master is written");
    for id in ["a.tif::$DATA", "collection::$INDEX_ALLOCATION%2Fmaster.tif"] {
        assert!(is_not_found(&root, id), "{id}");
    }
    resolve(&root, "a.tif").expect("the master resolves");
}

/// No rule holds this: the root is in the extended form, where these are
/// names like others.
#[cfg(windows)]
#[test]
fn a_name_that_was_a_devices_is_a_files() {
    let (dir, root) = served().expect("the master is written");
    fs::write(dir.path().join("a.tif"), MASTER).expect("the master is written");
    for id in [
        "NUL",
        "nul.tif",
        "COM1",
        "NUL%20.tif",
        "a.tif.",
        "a.tif%20",
        "a%3F.tif",
    ] {
        assert!(is_not_found(&root, id), "{id}");
    }
    let extended = dir.path().canonicalize().expect("the root exists");
    fs::write(extended.join("nul.tif"), MASTER).expect("the master is written");
    resolve(&root, "nul.tif").expect("the master resolves");
}

#[cfg(unix)]
#[test]
fn a_colon_is_a_letter_like_another_elsewhere() {
    let (dir, root) = served().expect("the master is written");
    for name in ["a.tif:stream", "C:x"] {
        fs::write(dir.path().join(name), MASTER).expect("the master is written");
        resolve(&root, name).expect("the master resolves");
    }
}

/// Permissions are what makes the master unreadable, so this holds for any
/// user but root. Windows has no such mode.
#[cfg(unix)]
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
