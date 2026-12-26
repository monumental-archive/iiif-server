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

/// Whether `err` is of a loop of links.
pub(crate) const fn is_loop_of_links(_err: &io::Error) -> bool {
    false
}
