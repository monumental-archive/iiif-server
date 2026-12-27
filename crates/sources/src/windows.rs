// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What opening a master takes on Windows.

use std::{fs::File, io, path::Path};

/// Open `path` to read it. No named pipe is under a directory here, so
/// nothing makes the open wait.
///
/// # Errors
///
/// The system's own.
pub(crate) fn open(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// The system's number for a name it cannot follow to its end, which is what
/// a loop of links is: `ERROR_CANT_RESOLVE_FILENAME`.
const UNRESOLVED: i32 = 1921;

/// Whether `err` is of a loop of links, which stable Rust names by no kind.
pub(crate) fn is_loop_of_links(err: &io::Error) -> bool {
    err.raw_os_error() == Some(UNRESOLVED)
}
