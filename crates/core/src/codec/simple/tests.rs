// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The advice a master that is decoded whole carries, and the refusals of
//! one that is not read.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

use super::*;

#[test]
fn only_a_large_master_is_advised_to_become_a_pyramid() {
    let advice = "untiled 4000001\u{d7}1 master decodes whole on every request; convert to a \
        pyramidal format for fast deep zoom: vips tiffsave in out.tif --tile --pyramid \
        --compression jpeg";
    for (width, expected) in [
        (4_000_001, vec![advice.to_owned()]),
        // Four million pixels exactly are not large.
        (4_000_000, vec![]),
    ] {
        let raster = Raster::zeroed(width, 1, Layout::Gray8).expect("the raster fits memory");
        assert_eq!(SimpleMaster { raster }.advisories(), expected, "{width}×1");
    }
}

/// A sound JPEG of a kind that is not read: lossless, each colour in a scan
/// of its own.
const LOSSLESS: &[u8] = include_bytes!("../../../../../tests/fixtures/layout_lossless_planes.jpg");

/// The size of the master that `bytes` open to as a JPEG.
///
/// # Errors
///
/// The words they are refused with.
fn opened(bytes: &[u8]) -> Result<(u32, u32), String> {
    SimpleMaster::from_jpeg(bytes)
        .map(|master| master.dimensions())
        .map_err(|err| err.to_string())
}

#[test]
fn a_jpeg_that_is_not_read_is_refused_with_its_remedy() {
    let what = "a JPEG that is not read: Unsupported lossless Huffman JPEG configuration: only \
        8-bit grayscale or full-resolution interleaved YCbCr/RGB is supported";
    assert_eq!(opened(LOSSLESS), Err(outside_the_matrix(what).to_string()));
}

#[test]
fn a_malformed_jpeg_is_corrupt() {
    assert_eq!(
        opened(b"\xFF\xD8\xFF\xD9"),
        Err("corrupt master: JPEG headers: \"Premature End of image\"".to_owned())
    );
}
