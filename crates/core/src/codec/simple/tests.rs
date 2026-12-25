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

/// A JPEG that ends where its image data would start: a Huffman table, then
/// the segments `frame` and `scan`.
fn header(frame: &[u8], scan: &[u8]) -> Vec<u8> {
    let table = b"\xFF\xC4\0\x15\0\x01\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x01";
    [b"\xFF\xD8", table.as_slice(), frame, scan].concat()
}

/// The one scan of a gray JPEG that is not lossless.
const GRAY_SCAN: &[u8] = b"\xFF\xDA\0\x08\x01\x01\0\0\x3F\0";

#[test]
fn what_the_decoder_will_not_decode_is_refused_when_opened() {
    let planes = "a JPEG that is not read: Unsupported lossless Huffman JPEG configuration: only \
        8-bit grayscale or full-resolution interleaved YCbCr/RGB is supported";
    let twelve_bit = header(b"\xFF\xC1\0\x0B\x0C\0\x10\0\x10\x01\x01\x11\0", GRAY_SCAN);
    for (jpeg, refusal) in [
        (LOSSLESS, outside_the_matrix(planes).to_string()),
        (
            &twelve_bit,
            outside_the_matrix("a JPEG of 12-bit samples").to_string(),
        ),
    ] {
        assert_eq!(opened(jpeg), Err(refusal));
    }
}

#[test]
fn a_jpeg_with_no_height_in_its_header_is_refused() {
    // Baseline, which the decoder reads, and progressive, which it does not.
    for (kind, scan) in [(0xC0, GRAY_SCAN), (0xC2, b"\xFF\xDA\0\x08\x01\x01\0\0\0\0")] {
        let frame = [0xFF, kind, 0, 0x0B, 8, 0, 0, 0, 0x10, 1, 1, 0x11, 0];
        assert_eq!(
            opened(&header(&frame, scan)),
            Err(
                "unsupported master: a JPEG whose height is not in its header but after its \
                image data (DNL) \u{2014} export it again from its source"
                    .to_owned()
            ),
            "{kind:#X}"
        );
    }
}

#[test]
fn a_malformed_jpeg_is_corrupt() {
    assert_eq!(
        opened(b"\xFF\xD8\xFF\xD9"),
        Err("corrupt master: JPEG headers: \"Premature End of image\"".to_owned())
    );
}

/// A 512×384 PNG whose image data is cut off.
const CUT_PNG: &[u8] = include_bytes!("../../../../../tests/fixtures/cut_rgb.png");

/// A 16×16 lossless JPEG that ends where its image data would start. In a
/// JPEG of any other kind, the decoder fills in what is missing.
const CUT_JPEG: &[u8] = include_bytes!("../../../../../tests/fixtures/cut_lossless_gray.jpg");

/// A 512×384 PNG.
const PNG: &[u8] = include_bytes!("../../../../../tests/fixtures/rgb_plain.png");

#[test]
fn opening_reads_the_header_and_no_pixel() {
    for (opened, (width, height), refusal) in [
        (
            SimpleMaster::from_png(CUT_PNG.to_vec()),
            (512, 384),
            "corrupt master: PNG decode: unexpected end of file",
        ),
        (
            SimpleMaster::from_jpeg(CUT_JPEG.to_vec()),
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
    let jpeg = header(
        b"\xFF\xC0\0\x0E\x08\0\x10\0\x10\x02\x01\x11\0\x02\x11\0",
        b"\xFF\xDA\0\x0A\x02\x01\0\x02\0\0\x3F\0",
    );
    let what = "a JPEG of 2 components";
    assert_eq!(opened(&jpeg), Err(outside_the_matrix(what).to_string()));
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
