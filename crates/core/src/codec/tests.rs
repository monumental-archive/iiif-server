// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The ladder every codec states its levels in, and what the codecs do
//! with a master no fixture is.

use std::{fs, io::Cursor, process::Command};

use tempfile::TempDir;

use super::*;

/// The committed pyramidal TIFF: 1024×768 in 256 px tiles.
const PYRAMID: &[u8] = include_bytes!("../../../../tests/fixtures/rgb_pyramid.tif");

/// The file `output` once a shell has run `commands` in a directory that
/// holds `file` under the name `input`. Each has to succeed.
fn run<'command>(
    (input, file): (&str, &[u8]),
    commands: impl IntoIterator<Item = &'command str>,
    output: &str,
) -> Vec<u8> {
    let scratch = TempDir::new().expect("a scratch directory");
    fs::write(scratch.path().join(input), file).expect("the file is written");
    for command in commands {
        let ran = Command::new("sh")
            .args(["-c", command])
            .current_dir(scratch.path())
            .output()
            .expect("there is a shell");
        assert!(
            ran.status.success(),
            "{command}: {}, {}",
            ran.status,
            String::from_utf8_lossy(&ran.stderr)
        );
    }
    fs::read(scratch.path().join(output)).expect("the commands write the file")
}

/// The copy that the commands of `remedy` make of `master`, run as they are
/// printed, whatever words come before them.
pub(super) fn copied(master: &[u8], remedy: &Remedy) -> Vec<u8> {
    let commands = remedy.commands.as_ref().expect("the remedy has commands");
    run(
        (commands.input, master),
        commands.in_order.iter().map(String::as_str),
        commands.output,
    )
}

/// The copy that `remedy` makes of `master`, opened. It leaves nothing to
/// the operator, and the copy needs no remedy of its own.
pub(super) fn remedied(master: &[u8], remedy: &Remedy) -> Box<dyn Master> {
    assert_eq!(remedy.first, None, "the commands are enough");
    let copy = open_master(Cursor::new(copied(master, remedy))).expect("the copy opens");
    assert_eq!(copy.advisories(), []);
    copy
}

/// The remedy a refusal names.
pub(super) fn remedy_of(refusal: CodecError) -> Remedy {
    match refusal {
        CodecError::Unsupported { what: _, remedy }
        | CodecError::LimitExceeded { what: _, remedy } => Some(remedy),
        CodecError::Corrupt { what: _, remedy } => remedy,
        CodecError::Raster(_) => None,
    }
    .expect("the refusal names a remedy")
}

/// Every pixel of a master, at its full size.
pub(super) fn whole(master: &mut dyn Master) -> Raster {
    let (width, height) = master.dimensions();
    let all = CropRect {
        x: 0,
        y: 0,
        width,
        height,
    };
    master
        .decode_crop(all, (width, height))
        .expect("the master decodes")
}

/// A side or a factor, which no caller here gives as zero.
fn nonzero(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).expect("the value is not zero")
}

/// The ladder of a base and the images after it, each a width and a height,
/// or `None` when one of them is not a level.
fn ladder((width, height): (u32, u32), reduced: &[(u32, u32)]) -> Option<Ladder> {
    let mut ladder = Ladder::new(width, height);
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

/// The factors of the levels after the base, `None` for one no whole number
/// gives.
fn factors(base: (u32, u32), reduced: &[(u32, u32)]) -> Vec<Option<u32>> {
    ladder(base, reduced)
        .expect("each is a level")
        .reduced
        .iter()
        .map(|level| level.factor().map(NonZeroU32::get))
        .collect()
}

#[test]
fn the_divisors_of_a_side_are_every_number_that_gives_the_level() {
    for (side, quotient) in [(48, 32), (48, 24), (100, 33), (10000, 79), (7, 1), (7, 7)] {
        let range = divisors(side, nonzero(quotient));
        for divisor in 1..=200 {
            let scale = Scale::one_to(nonzero(divisor));
            assert_eq!(
                range.contains(&divisor),
                scale.down(side) == quotient || scale.up(side) == quotient,
                "{side} by {divisor} to {quotient}"
            );
        }
    }
    assert_eq!(divisors(10000, nonzero(79)), 126..=128);
    assert_eq!(*divisors(7, nonzero(1)).end(), u32::MAX - 1);
}

#[test]
fn the_nearest_multiple_is_taken_from_the_numbers_that_fit() {
    let nearest = |numbers, step, side, quotient| {
        nearest_multiple(&numbers, nonzero(step), (side, nonzero(quotient))).map(NonZeroU32::get)
    };
    // The ratio is 10, then 10.5, 10.4 and 10.6.
    assert_eq!(nearest(1..=100, 1, 100, 10), Some(10));
    assert_eq!(nearest(1..=100, 1, 21, 2), Some(10), "the smaller of two");
    assert_eq!(nearest(1..=100, 1, 52, 5), Some(10));
    assert_eq!(nearest(1..=100, 1, 53, 5), Some(11));
    // Multiples of 4: 8 and 12 are as near to 10, and 12 nearer to 10.6.
    assert_eq!(nearest(1..=100, 4, 100, 10), Some(8));
    assert_eq!(nearest(1..=100, 4, 53, 5), Some(12));
    // The first and the last that fit, when the nearest does not.
    assert_eq!(nearest(13..=100, 4, 100, 10), Some(16));
    assert_eq!(nearest(1..=7, 4, 100, 10), Some(4));
    // One multiple in the range, and none.
    assert_eq!(nearest(9..=12, 4, 100, 10), Some(12));
    assert_eq!(nearest(8..=11, 4, 100, 10), Some(8));
    assert_eq!(nearest(9..=11, 4, 100, 10), None);
}

#[test]
fn a_level_states_the_whole_number_it_is_divided_by() {
    // An odd side goes up, down, or each its own way.
    for level in [(513, 385), (512, 384), (513, 384), (512, 385)] {
        assert_eq!(factors((1025, 769), &[level]), [Some(2)], "{level:?}");
    }
    // A pixel past the quotient, on one side and on the other.
    assert_eq!(factors((1024, 768), &[(513, 384)]), [None]);
    assert_eq!(factors((1024, 768), &[(512, 383)]), [None]);
    assert_eq!(factors((48, 48), &[(32, 32)]), [None]);
}

#[test]
fn a_small_level_continues_its_ladder() {
    // vips halves 1413 by 16481 to 11 by 128, which 129 fits as well, and
    // is nearer to 16481 / 128.
    let levels = [
        (706, 8240),
        (353, 4120),
        (176, 2060),
        (88, 1030),
        (44, 515),
        (22, 257),
        (11, 128),
    ];
    let halved = [2, 4, 8, 16, 32, 64, 128].map(Some);
    assert_eq!(factors((1413, 16481), &levels), halved);
    assert_eq!(
        factors(
            (16481, 1413),
            &levels.map(|(width, height)| (height, width))
        ),
        halved
    );
    // No multiple of 2 fits the second level: the nearest of all that do.
    assert_eq!(factors((90, 90), &[(45, 45), (30, 30)]), [Some(2), Some(3)]);
    // A level of no whole number starts no multiples.
    assert_eq!(factors((48, 48), &[(32, 32), (16, 16)]), [None, Some(3)]);
}

#[test]
fn a_ladder_need_not_halve() {
    // Thirds, rounded down and rounded up.
    assert_eq!(
        factors((1000, 700), &[(333, 233), (111, 77), (37, 25)]),
        [3, 9, 27].map(Some)
    );
    assert_eq!(
        factors((1000, 700), &[(334, 234), (112, 78), (38, 26)]),
        [3, 9, 27].map(Some)
    );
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
            // Rounded up, a pixel asked at its own size is reduced by one.
            ([7, 7, 1, 1], (1, 1), 0, [7, 7, 1, 1]),
            ([7, 7, 2, 2], (1, 1), 1, [4, 4, 2, 2]),
            // Pixels 1 and 2 are the level's from 2/3 to 2, and rows 2 to 6
            // are its rows from 4/3 to 14/3.
            ([1, 2, 2, 5], (2, 4), 1, [0, 1, 2, 4]),
        ],
    );
}

/// The region of the half level of an image 255 × 191, its first pixel at
/// `origin`, that each region of the image touches.
#[track_caller]
fn assert_halved(origin: (u32, u32), regions: &[(Area, Area)]) {
    let ladder = Ladder::on_grid(origin, (255, 191), [nonzero(2)]);
    let level = ladder.level(1).expect("the half level is there");
    let crop = |[x, y, width, height]: Area| CropRect {
        x,
        y,
        width,
        height,
    };
    for &(region, mapped) in regions {
        assert_eq!(
            level.region(ladder.origin, crop(region)),
            crop(mapped),
            "{region:?} from {origin:?}"
        );
    }
}

#[test]
fn a_region_is_mapped_from_where_the_image_lies() {
    // Columns 1 to 255 of the grid: the half level's are 1 to 127, and
    // column 1 is under none of them.
    assert_halved(
        (1, 1),
        &[
            ([0, 0, 255, 191], [0, 0, 127, 95]),
            // The first pixel, alone and with its neighbour, then those two.
            ([0, 0, 1, 1], [0, 0, 1, 1]),
            ([0, 0, 2, 2], [0, 0, 1, 1]),
            ([1, 1, 1, 1], [0, 0, 1, 1]),
            ([1, 1, 3, 3], [0, 0, 2, 2]),
            // The last pixel, alone and with its neighbour.
            ([254, 190, 1, 1], [126, 94, 1, 1]),
            ([253, 189, 2, 2], [126, 94, 1, 1]),
        ],
    );
    // An even origin moves every pixel of the level by its half.
    assert_halved(
        (2, 4),
        &[
            ([0, 0, 255, 191], [0, 0, 128, 96]),
            ([0, 0, 1, 1], [0, 0, 1, 1]),
            ([254, 190, 1, 1], [127, 95, 1, 1]),
        ],
    );
}

#[test]
fn an_origin_of_zero_is_the_ladder_of_the_size_alone() {
    let ladder = Ladder::on_grid((0, 0), (255, 191), [2, 4, 8].map(nonzero));
    let sizes: Vec<_> = ladder
        .reduced
        .iter()
        .map(|level| (level.width, level.height, level.factor()))
        .collect();
    assert_eq!(
        sizes,
        [
            (128, 96, Some(nonzero(2))),
            (64, 48, Some(nonzero(4))),
            (32, 24, Some(nonzero(8)))
        ]
    );
    assert_halved(
        (0, 0),
        &[
            ([0, 0, 1, 1], [0, 0, 1, 1]),
            ([1, 1, 2, 2], [0, 0, 2, 2]),
            ([254, 190, 1, 1], [127, 95, 1, 1]),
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
    let guarded =
        |height| guard_resident_pixels(1, height, "in.png").map_err(|err| err.to_string());
    assert_eq!(guarded(ceiling), Ok(()));
    assert_eq!(
        guarded(ceiling.saturating_add(1)),
        Err(
            "limit exceeded: 1\u{d7}268435457 exceeds the whole-decode ceiling of 268435456 \
            pixels; masters this large must be pyramidal \u{2014} convert with: vips tiffsave \
            in.png out.tif --tile --pyramid --compression deflate"
                .to_owned()
        )
    );
}

#[test]
fn a_remedy_prints_its_words_its_commands_or_both() {
    let commands = || {
        let steps = ["b in.a c", "d c e"].map(str::to_owned);
        Commands::new("in.a", steps.to_vec(), "f e out.g".to_owned(), "out.g")
    };
    for (remedy, printed) in [
        (Remedy::words("look at it"), "look at it"),
        (
            Remedy::commands(commands()),
            "convert with: b in.a c && d c e && f e out.g",
        ),
        (
            Remedy::words_then_commands("look at it", commands()),
            "look at it, then convert with: b in.a c && d c e && f e out.g",
        ),
    ] {
        assert_eq!(remedy.to_string(), printed);
        let what = || "it is odd".to_owned();
        let advice = Advice {
            what: what(),
            remedy: remedy.clone(),
        };
        assert_eq!(advice.to_string(), format!("it is odd \u{2014} {printed}"));
        for (err, kind) in [
            (
                CodecError::Unsupported {
                    what: what(),
                    remedy: remedy.clone(),
                },
                "unsupported master",
            ),
            (
                CodecError::Corrupt {
                    what: what(),
                    remedy: Some(remedy.clone()),
                },
                "corrupt master",
            ),
            (
                CodecError::LimitExceeded {
                    what: what(),
                    remedy,
                },
                "limit exceeded",
            ),
        ] {
            assert_eq!(
                err.to_string(),
                format!("{kind}: it is odd \u{2014} {printed}")
            );
        }
    }
    assert_eq!(
        CodecError::corrupt("it is odd").to_string(),
        "corrupt master: it is odd"
    );
}

#[test]
fn a_pyramid_debugs_as_its_levels_and_not_its_file() {
    let tiff = TiffPyramid::open(Cursor::new(PYRAMID)).expect("the pyramid opens");
    let ladder = ladder((1024, 768), &[(512, 384), (256, 192)]).expect("each is a level");
    let tilings = [Tiling {
        tile: (nonzero(256), nonzero(256)),
        samples: Samples::Rgb,
        row_bytes: 768,
    }; 3];
    assert_eq!(
        format!("{tiff:?}"),
        format!("TiffPyramid {{ ladder: {ladder:?}, tilings: {tilings:?}, current_ifd: 2, .. }}")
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
                pyramidal TIFF, JP2/HTJ2K, JPEG, PNG) \u{2014} make it 8-bit gray or sRGB \
                first, then convert with: vips tiffsave in out.tif --tile --pyramid \
                --compression deflate"
                    .to_owned()
            )
        );
    }
}

/// What a refusal says to do about a chunky image of unsigned samples, in
/// tiles that libvips reads.
fn said_of(color: PhotometricInterpretation, (samples, bits): (u16, u16), extra: &[u16]) -> String {
    Stored {
        color,
        samples,
        extra: extra.to_vec(),
        bits,
        format: SampleFormat::Uint,
        planes: PlanarConfiguration::Chunky,
    }
    .remedy(true)
    .to_string()
}

#[test]
fn a_conversion_has_a_step_for_each_reason_and_no_other() {
    use PhotometricInterpretation::{BlackIsZero, CMYK, IccLab, ItuLab, RGB, RGBPalette};
    let onto_white = "vips flatten in.tif flatten.v --background";
    for (color, stored, extra, steps, last) in [
        (BlackIsZero, (1, 2), &[][..], String::new(), "in.tif"),
        (RGBPalette, (1, 4), &[], String::new(), "in.tif"),
        // White is the largest value of the depth.
        (
            RGB,
            (4, 8),
            &[1],
            format!("{onto_white} 255 && "),
            "flatten.v",
        ),
        (
            RGB,
            (4, 16),
            &[2],
            format!("{onto_white} 65535 && "),
            "flatten.v",
        ),
        (
            BlackIsZero,
            (2, 8),
            &[],
            format!("{onto_white} 255 && "),
            "flatten.v",
        ),
        // An alpha and a sample past it.
        (
            RGB,
            (5, 8),
            &[2, 0],
            "vips extract_band in.tif extract_band.v 0 --n 4 && vips flatten extract_band.v \
            flatten.v --background 255 && "
                .to_owned(),
            "flatten.v",
        ),
        // Another colour, and an alpha: sRGB is 8-bit.
        (
            CMYK,
            (5, 16),
            &[1],
            "vips colourspace in.tif colourspace.v srgb && vips flatten colourspace.v \
            flatten.v --background 255 && "
                .to_owned(),
            "flatten.v",
        ),
        (
            CMYK,
            (5, 8),
            &[0],
            "vips extract_band in.tif extract_band.v 0 --n 4 && vips colourspace \
            extract_band.v colourspace.v srgb && "
                .to_owned(),
            "colourspace.v",
        ),
        (
            IccLab,
            (3, 16),
            &[],
            "vips colourspace in.tif colourspace.v srgb && ".to_owned(),
            "colourspace.v",
        ),
        (
            ItuLab,
            (3, 32),
            &[],
            "vips colourspace in.tif colourspace.v srgb && ".to_owned(),
            "colourspace.v",
        ),
    ] {
        assert_eq!(
            said_of(color, stored, extra),
            format!(
                "convert with: {steps}vips tiffsave {last} out.tif --tile --pyramid \
                --compression deflate"
            ),
            "{color:?}, {stored:?}, {extra:?}"
        );
    }
}

#[test]
fn samples_vips_may_not_read_are_made_plain_first() {
    use PhotometricInterpretation::{BlackIsZero, RGB, RGBPalette, YCbCr};
    let plain = "make it 8-bit gray or sRGB first, then ";
    for (color, stored, first) in [
        (BlackIsZero, (1, 1), ""),
        (BlackIsZero, (1, 16), ""),
        (RGB, (3, 16), ""),
        (YCbCr, (3, 8), ""),
        (BlackIsZero, (1, 12), plain),
        (RGB, (3, 4), plain),
        (YCbCr, (3, 16), plain),
        (RGBPalette, (1, 16), plain),
    ] {
        assert_eq!(
            said_of(color, stored, &[]),
            format!(
                "{first}convert with: vips tiffsave in.tif out.tif --tile --pyramid \
                --compression deflate"
            ),
            "{color:?}, {stored:?}"
        );
    }
}

#[test]
fn a_chunk_of_a_depth_opening_refuses_is_corrupt() {
    assert_eq!(
        eight_bit(DecodingResult::U32(vec![1])).map_err(|err| err.to_string()),
        Err("corrupt master: a tile is not of the depth its image was opened with".to_owned())
    );
}

#[test]
fn ycbcr_is_converted_with_libjpegs_weights() {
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
        assert_eq!(rgb_from_ycbcr(ycbcr.to_vec()), rgb, "{ycbcr:?}");
    }
}
