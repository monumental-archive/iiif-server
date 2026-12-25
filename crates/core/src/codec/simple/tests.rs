// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What opening a master that is decoded whole reads, the advice it carries,
//! and the refusals of one that is not read.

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
        let master = SimpleMaster::opened(width, 1, Encoded::Png(Vec::new()))
            .expect("the size is under the ceiling");
        assert_eq!(master.advisories(), expected, "{width}×1");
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
    SimpleMaster::from_jpeg(bytes.to_vec())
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

/// The header of a 16×16 gray lossless JPEG, whole, and none of its image
/// data. Cut from a JPEG of any other kind, the decoder fills in what is
/// missing.
const JPEG_HEADER: &[u8] = b"\xFF\xD8\
    \xFF\xC4\0\x15\0\x01\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x01\
    \xFF\xC3\0\x0B\x08\0\x10\0\x10\x01\x01\x11\0\
    \xFF\xDA\0\x08\x01\x01\0\x01\0\0";

/// A 512×384 PNG.
const PNG: &[u8] = include_bytes!("../../../../../tests/fixtures/rgb_plain.png");

#[test]
fn opening_reads_the_header_and_no_pixel() {
    let png = PNG.get(..1000).expect("the fixture is longer").to_vec();
    for (opened, (width, height), refusal) in [
        (
            SimpleMaster::from_png(png),
            (512, 384),
            "corrupt master: PNG decode: unexpected end of file",
        ),
        (
            SimpleMaster::from_jpeg(JPEG_HEADER.to_vec()),
            (16, 16),
            "corrupt master: JPEG decode: I/O errors Not enough bytes, expected 1 but found 0\n",
        ),
    ] {
        let mut master = opened.expect("the header is whole");
        assert_eq!(master.dimensions(), (width, height));
        assert_eq!(
            master.describe(),
            Ladder::new(width, height, []).describe(None)
        );
        let whole = CropRect {
            x: 0,
            y: 0,
            width,
            height,
        };
        let err = master
            .decode_crop(whole, (width, height))
            .expect_err("the image data is cut off");
        assert_eq!(err.to_string(), refusal);
    }
}

#[test]
fn every_crop_is_cut_from_one_decode() {
    let mut master = SimpleMaster::from_png(PNG.to_vec()).expect("the master opens");
    let corner = CropRect {
        x: 0,
        y: 0,
        width: 2,
        height: 2,
    };
    let first = master
        .decode_crop(corner, (2, 2))
        .expect("the crop decodes");
    // With the file gone, only the pixels already decoded can answer.
    master.encoded = Encoded::Png(Vec::new());
    let again = master
        .decode_crop(corner, (2, 2))
        .expect("the image is decoded already");
    assert_eq!(again, first);
}

#[test]
fn a_jpeg_of_two_components_is_refused_when_opened() {
    let header = b"\xFF\xD8\
        \xFF\xC4\0\x15\0\x01\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x01\
        \xFF\xC0\0\x0E\x08\0\x10\0\x10\x02\x01\x11\0\x02\x11\0\
        \xFF\xDA\0\x0A\x02\x01\0\x02\0\0\x3F\0";
    let what = "a JPEG that is not read: it has 2 components";
    assert_eq!(opened(header), Err(outside_the_matrix(what).to_string()));
}

#[test]
fn an_indexed_png_without_its_palette_is_refused_when_opened() {
    let indexed = include_bytes!("../../../../../tests/fixtures/layout_palette.png");
    let start = indexed
        .windows(4)
        .position(|name| name == b"PLTE")
        .expect("the fixture has a palette");
    // An ancillary chunk of a name no decoder knows is skipped.
    let mut bytes = indexed.to_vec();
    bytes
        .get_mut(start..)
        .and_then(|chunk| chunk.first_chunk_mut())
        .map(|name| *name = *b"plTe")
        .expect("the name is four bytes");
    let err = SimpleMaster::from_png(bytes).expect_err("there is no palette");
    assert_eq!(
        err.to_string(),
        "corrupt master: PNG headers: an indexed image has no palette"
    );
}
