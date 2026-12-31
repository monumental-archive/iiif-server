// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! TIFFs of two pages whose first image is not read.

use std::{fs, io};

use iiif_harness::repository;

/// What is changed of a file: bytes it has, and those that are there after. They
/// are as many.
pub(crate) type Edit = (&'static [u8], &'static [u8]);

/// The fixture `two_pages.tif` with its first image made one that is not read,
/// by edits of its first directory: an image in neither strips nor tiles, as an
/// old-style JPEG may be, one of an unknown colour, and one whose samples are
/// not all as deep.
pub(crate) const UNREAD_FIRST: [&[Edit]; 3] = [
    &[
        // Compression, 8 made 6.
        (
            b"\x03\x01\x03\0\x01\0\0\0\x08\0",
            b"\x03\x01\x03\0\x01\0\0\0\x06\0",
        ),
        // The places of the six tiles and their lengths made tags 513 and 514.
        (b"\x44\x01\x04\0\x06\0\0\0", b"\x01\x02\x04\0\x01\0\0\0"),
        (b"\x45\x01\x04\0\x06\0\0\0", b"\x02\x02\x04\0\x01\0\0\0"),
    ],
    // The colour, 2 made 999.
    &[(
        b"\x06\x01\x03\0\x01\0\0\0\x02\0",
        b"\x06\x01\x03\0\x01\0\0\0\xE7\x03",
    )],
    // The place of the three depths made 0x24BE, the end of the file, where
    // [`with_an_unread_first`] writes others.
    &[(
        b"\x02\x01\x03\0\x03\0\0\0\x48\x0D",
        b"\x02\x01\x03\0\x03\0\0\0\xBE\x24",
    )],
];

/// The fixture `two_pages.tif` after these `edits`, each made where its bytes are
/// first.
///
/// # Errors
///
/// The fixture cannot be read, or lacks bytes that are to be changed.
pub(crate) fn with_an_unread_first(edits: &[Edit]) -> io::Result<Vec<u8>> {
    let mut file = fs::read(repository("tests/fixtures/two_pages.tif"))?;
    for (before, after) in edits {
        let at = file
            .windows(before.len())
            .position(|window| window == *before)
            .ok_or_else(|| io::Error::other("the fixture has other bytes"))?;
        file.splice(at..at.saturating_add(before.len()), after.iter().copied());
    }
    // Where the last edit says that they are.
    file.resize(0x24BE, 0);
    file.extend([8, 0, 8, 0, 16, 0]);
    Ok(file)
}
