// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What opening a master takes on Unix.

use std::{fs::File, io, os::unix::fs::OpenOptionsExt as _, path::Path};

/// Open `path` to read it. The open of a named pipe would wait for a writer,
/// and this one does not.
///
/// # Errors
///
/// The system's own.
pub(crate) fn open(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}

/// Whether `err` is of a loop of links, which stable Rust names by no kind.
pub(crate) fn is_loop_of_links(err: &io::Error) -> bool {
    err.raw_os_error() == Some(libc::ELOOP)
}
