// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The ladder every codec states its levels in, and what the codecs do
//! with a master no fixture is.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

use std::io::Cursor;

use super::*;

/// The committed pyramidal TIFF: 1024×768 in 256 px tiles.
const PYRAMID: &[u8] = include_bytes!("../../../../tests/fixtures/rgb_pyramid.tif");

/// A side or a factor, which no caller here gives as zero.
fn nonzero(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).expect("the value is not zero")
}

/// The ladder of a base and the images after it, each a width and a height,
/// or `None` when one of them is not a level.
fn ladder((width, height): (u32, u32), reduced: &[(u32, u32)]) -> Option<Ladder> {
    let mut ladder = Ladder::new(width, height, []);
    for &(level_width, level_height) in reduced {
        let level = ladder.level_below(level_width, level_height)?;
        ladder.reduced.push(level);
    }
    Some(ladder)
}

#[test]
fn covering_rounds_outwards() {
    let tenth = Scale::one_to(nonzero(10));
    assert_eq!(tenth.covering(0, 10), 0..1);
    assert_eq!(tenth.covering(9, 2), 0..2);
    assert_eq!(tenth.covering(10, 1), 1..2);
    assert_eq!(Scale::one_to(NonZeroU32::MIN).covering(5, 0), 5..5);
    // Two blocks to three pixels: the second straddles the second pixel.
    let two_thirds = Scale {
        blocks: 2,
        pixels: nonzero(3),
    };
    assert_eq!(two_thirds.covering(1, 1), 0..2);
    assert_eq!(two_thirds.covering(3, 3), 2..4);
}

#[test]
fn a_level_states_the_whole_number_it_is_divided_by() {
    for (base, level, factor) in [
        ((1024, 768), (512, 384), Some(2)),
        // An odd side goes up, down, or each its own way.
        ((1025, 769), (513, 385), Some(2)),
        ((1025, 769), (512, 384), Some(2)),
        ((1025, 769), (513, 384), Some(2)),
        // A pixel past either rounding, on one side.
        ((1024, 768), (513, 384), None),
        ((1024, 768), (512, 383), None),
        // The ratio of the short side is nearer to 33.
        ((1400, 4962), (43, 155), Some(32)),
        ((4962, 1400), (155, 43), Some(32)),
        // A ratio of a half goes up.
        ((10, 10), (4, 4), Some(3)),
        ((48, 48), (32, 32), None),
        ((48, 48), (0, 0), None),
    ] {
        assert_eq!(
            whole_factor(base, level).map(NonZeroU32::get),
            factor,
            "{base:?} to {level:?}"
        );
    }
}

#[test]
fn a_level_is_smaller_and_of_the_same_shape() {
    let whole = |factor| Some(Relation::Whole(nonzero(factor)));
    for (base, levels, relation) in [
        ((48, 48), &[(24, 24)][..], whole(2)),
        // A pixel off in height on either side, then two.
        ((48, 48), &[(24, 25)], {
            Some(Relation::Resized(nonzero(48), nonzero(48)))
        }),
        ((48, 48), &[(24, 23)], {
            Some(Relation::Resized(nonzero(48), nonzero(48)))
        }),
        ((48, 48), &[(24, 26)], None),
        ((48, 48), &[(24, 22)], None),
        // The same picture upright: the width is the side that is rounded.
        ((2000, 20000), &[(62, 625)], whole(32)),
        ((20000, 2000), &[(625, 62)], whole(32)),
        ((2000, 20000), &[(61, 625)], None),
        ((20000, 2000), &[(625, 61)], None),
        // No smaller than the image before, on one side or the other.
        ((48, 47), &[(48, 46)], None),
        ((47, 48), &[(46, 48)], None),
        ((48, 48), &[(24, 24), (24, 23)], None),
        ((48, 48), &[(24, 24), (23, 24)], None),
        ((48, 48), &[(24, 24), (12, 12)], whole(4)),
    ] {
        assert_eq!(
            ladder(base, levels)
                .and_then(|ladder| ladder.level(levels.len()))
                .map(|level| level.relation),
            relation,
            "{base:?}, then {levels:?}"
        );
    }
}

/// A region's `x`, `y`, width and height.
type Area = [u32; 4];

/// Each region drawn at its output size comes from
/// the level numbered, and from that region of it.
#[track_caller]
fn assert_chosen(ladder: &Ladder, choices: &[(Area, (u32, u32), usize, Area)]) {
    let crop = |[x, y, width, height]: Area| CropRect {
        x,
        y,
        width,
        height,
    };
    for &(region, output, level, mapped) in choices {
        assert_eq!(
            ladder.choose(crop(region), output),
            (level, crop(mapped)),
            "{region:?} at {output:?}"
        );
    }
}

#[test]
fn a_level_serves_its_own_size_and_tiles() {
    let up = ladder((1025, 769), &[(513, 385), (257, 193)]).expect("each is a level");
    let whole = [0, 0, 1025, 769];
    assert_chosen(
        &up,
        &[
            // A level's own size, a pixel over on each side, and one short.
            (whole, (513, 385), 1, [0, 0, 513, 385]),
            (whole, (514, 385), 0, whole),
            (whole, (513, 386), 0, whole),
            (whole, (512, 384), 1, [0, 0, 513, 385]),
            (whole, (257, 193), 2, [0, 0, 257, 193]),
            (whole, (1, 1), 2, [0, 0, 257, 193]),
            // Tiles: inside, at the edge, and a last one a pixel wide.
            ([512, 256, 256, 256], (128, 128), 1, [256, 128, 128, 128]),
            ([768, 0, 257, 256], (129, 128), 1, [384, 0, 129, 128]),
            ([1024, 0, 1, 768], (1, 384), 1, [512, 0, 1, 384]),
        ],
    );
}

#[test]
fn a_level_rounded_down_serves_the_edge_with_its_last_pixel() {
    let down = ladder((1025, 769), &[(512, 384), (256, 192)]).expect("each is a level");
    assert_chosen(
        &down,
        &[
            ([768, 0, 257, 256], (129, 128), 1, [384, 0, 128, 128]),
            ([1024, 0, 1, 768], (1, 384), 1, [511, 0, 1, 384]),
            ([0, 768, 1024, 1], (512, 1), 1, [0, 383, 512, 1]),
        ],
    );
}

#[test]
fn a_small_region_is_no_coarser_than_it_is_reduced() {
    let up = ladder((1025, 769), &[(513, 385), (257, 193)]).expect("each is a level");
    assert_chosen(
        &up,
        &[
            // At its own size, though each level has a pixel for it.
            ([3, 3, 1, 1], (1, 1), 0, [3, 3, 1, 1]),
            ([3, 3, 2, 2], (2, 2), 0, [3, 3, 2, 2]),
            ([3, 3, 2, 2], (1, 1), 1, [1, 1, 2, 2]),
            ([4, 4, 3, 3], (1, 1), 1, [2, 2, 2, 2]),
            ([4, 4, 4, 4], (1, 1), 2, [1, 1, 1, 1]),
            // One side is enough, whichever it is.
            ([4, 4, 1, 4], (1, 1), 2, [1, 1, 1, 1]),
            ([4, 4, 4, 1], (1, 1), 2, [1, 1, 1, 1]),
        ],
    );
}

#[test]
fn a_level_of_no_whole_fraction_is_mapped_by_its_sizes() {
    let resized = ladder((48, 48), &[(32, 32)]).expect("the second is a level");
    assert_chosen(
        &resized,
        &[
            ([24, 0, 24, 48], (16, 32), 1, [16, 0, 16, 32]),
            ([24, 0, 24, 48], (17, 32), 0, [24, 0, 24, 48]),
            // Pixels 1 and 2 are the level's from 2/3 to 2, and rows 2 to 6
            // are its rows from 4/3 to 14/3.
            ([1, 2, 2, 5], (2, 4), 1, [0, 1, 2, 4]),
        ],
    );
}

#[test]
fn a_factor_two_levels_share_is_described_once() {
    // A hundred by three is 34 rounded up and 33 rounded down; 99 is no
    // hundred divided by a whole number.
    let ladder = ladder((100, 100), &[(99, 99), (34, 34), (33, 33)]).expect("each is a level");
    let size = |side| SizeEntry {
        width: side,
        height: side,
    };
    let described = |tiles| ImageDescription {
        width: 100,
        height: 100,
        tiles,
        sizes: [33, 34, 99, 100].map(size).to_vec(),
    };
    let tiles = |width, height| TileSet {
        width,
        height,
        scale_factors: vec![1, 3],
    };
    assert_eq!(ladder.describe(None), described(vec![]));
    assert_eq!(
        ladder.describe(Some((16, 16))),
        described(vec![tiles(16, None)])
    );
    assert_eq!(
        ladder.describe(Some((16, 32))),
        described(vec![tiles(16, Some(32))])
    );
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
    let ladder = ladder((1024, 768), &[(512, 384), (256, 192)]).expect("each is a level");
    assert_eq!(
        format!("{tiff:?}"),
        format!("TiffPyramid {{ ladder: {ladder:?}, tile: (256, 256), current_ifd: 2, .. }}")
    );
}

#[test]
fn a_level_the_file_does_not_hold_is_corrupt() {
    let mut tiff = TiffPyramid::open(Cursor::new(PYRAMID)).expect("the pyramid opens");
    assert_eq!(
        tiff.decode_region(3, 0, 0, 1, 1)
            .map_err(|err| err.to_string()),
        Err("corrupt master: no level with IFD 3".to_owned())
    );
}

#[test]
fn an_empty_tile_is_corrupt() {
    assert_eq!(
        tile_sides((256, 128)).map_err(|err| err.to_string()),
        Ok((nonzero(256), nonzero(128)))
    );
    for sides in [(0, 256), (256, 0)] {
        assert_eq!(
            tile_sides(sides).map_err(|err| err.to_string()),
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
    let level = LevelInfo::divided(1, 1, NonZeroU32::MIN);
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
