// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The block arithmetic both pyramid codecs share, and what they do with
//! a master no fixture is.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

use std::io::Cursor;

use super::*;

/// The committed pyramidal TIFF: 1024×768 in 256 px tiles.
const PYRAMID: &[u8] = include_bytes!("../../../../tests/fixtures/rgb_pyramid.tif");

#[test]
fn covering_rounds_outwards() {
    let ten = NonZeroU32::new(10).expect("ten is not zero");
    assert_eq!(covering(0, 10, ten), 0..1);
    assert_eq!(covering(9, 2, ten), 0..2);
    assert_eq!(covering(10, 1, ten), 1..2);
    assert_eq!(covering(5, 0, NonZeroU32::MIN), 5..5);
}

#[test]
fn edge_within_refuses_empty_and_outside_runs() {
    assert_eq!(edge_within(3, 4, 7), Some(7));
    assert_eq!(edge_within(3, 5, 7), None, "past the limit");
    assert_eq!(edge_within(3, 0, 7), None, "empty");
    assert_eq!(edge_within(1, u32::MAX, u32::MAX), None, "past u32");
}

#[test]
fn the_whole_decode_ceiling_admits_its_own_size() {
    let ceiling = u32::try_from(MAX_RESIDENT_PIXELS).expect("the ceiling fits one side");
    assert_eq!(
        guard_resident_pixels(1, ceiling).map_err(|err| err.to_string()),
        Ok(())
    );
    assert_eq!(
        guard_resident_pixels(1, ceiling.saturating_add(1)).map_err(|err| err.to_string()),
        Err(
            "limit exceeded: 1\u{d7}268435457 exceeds the whole-decode ceiling of \
            268435456 pixels; masters this large must be pyramidal: vips \
            tiffsave in out.tif --tile --pyramid --compression jpeg"
                .to_owned()
        )
    );
}

#[test]
fn a_pyramid_debugs_as_its_levels_and_not_its_file() {
    let tiff = TiffPyramid::open(Cursor::new(PYRAMID)).expect("the pyramid opens");
    let (base, reduced) = (tiff.base, &tiff.reduced);
    assert_eq!(
        format!("{tiff:?}"),
        format!("TiffPyramid {{ base: {base:?}, reduced: {reduced:?}, current_ifd: 2, .. }}")
    );
}

#[test]
fn a_level_with_empty_tiles_is_corrupt() {
    for (tile_width, tile_height) in [(0, 256), (256, 0)] {
        let mut tiff = TiffPyramid::open(Cursor::new(PYRAMID)).expect("the pyramid opens");
        tiff.base.tile_width = tile_width;
        tiff.base.tile_height = tile_height;
        assert_eq!(
            tiff.decode_region(0, 0, 0, 1, 1)
                .map_err(|err| err.to_string()),
            Err("corrupt master: level has empty tiles".to_owned())
        );
    }
}

#[test]
fn a_file_shorter_than_any_signature_is_unrecognized() {
    for bytes in [b"".as_slice(), b"\0\0\0\x0CjP  \r\n\x87"] {
        assert_eq!(
            open_master(Cursor::new(bytes))
                .map(|master| master.dimensions())
                .map_err(|err| err.to_string()),
            Err(
                "unsupported master: unrecognized master format (supported: \
                pyramidal TIFF, JP2/HTJ2K, JPEG, PNG)"
                    .to_owned()
            )
        );
    }
}

#[test]
fn ycbcr_is_converted_with_libjpegs_weights() {
    // One tile, whose level is only for a refusal to name.
    let level = LevelInfo {
        ifd: 0,
        width: 1,
        height: 1,
        tile_width: 1,
        tile_height: 1,
        scale_factor: 1,
    };
    // Black, white, each primary at full chroma, a pixel whose red is past
    // 255, then one whose red and blue are below zero and whose green,
    // 65.4994 by the six-digit weights, is 65.5009 by libjpeg's.
    for (ycbcr, rgb) in [
        ([0, 128, 128], [0, 0, 0]),
        ([255, 128, 128], [255, 255, 255]),
        ([76, 85, 255], [254, 0, 0]),
        ([150, 44, 21], [0, 255, 1]),
        ([29, 255, 107], [0, 0, 254]),
        ([255, 128, 255], [255, 164, 255]),
        ([0, 2, 97], [0, 66, 0]),
    ] {
        let tile = DecodingResult::U8(ycbcr.to_vec());
        let converted = raster_from_decoded(tile, ColorType::YCbCr(8), 1, 1, level)
            .expect("the tile holds its one pixel");
        assert_eq!(converted.data(), rgb, "{ycbcr:?}");
    }
}
