// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The ladder every codec states its levels in, and what the codecs do
//! with a master no fixture is.

use core::{
    num::NonZeroUsize,
    sync::atomic::{AtomicUsize, Ordering},
};
use std::{fs, io::Cursor, process::Command, thread};

use tempfile::TempDir;
use tiff::{
    TiffResult,
    encoder::{
        TiffEncoder,
        compression::{CompressionAlgorithm as _, Deflate, Lzw, Packbits},
    },
};

use super::*;

#[path = "../../tests/support/tiled_tiff.rs"]
mod tiled_tiff;

use tiled_tiff::{TiledImage, tiled_tiff};

/// The committed pyramidal TIFF: 1024×768 in 256 px tiles.
const PYRAMID: &[u8] = include_bytes!("../../../../tests/fixtures/rgb_pyramid.tif");

/// The file `output` once a shell has run `commands` in a directory that
/// holds `file` under the name `input`.
///
/// # Errors
///
/// A command fails: which one, how it ends and what it says. Or there is no
/// scratch directory, no shell or no such output.
pub(super) fn run(
    (input, file): (&str, &[u8]),
    commands: &[String],
    output: &str,
) -> Result<Vec<u8>, String> {
    let scratch = TempDir::new().map_err(|err| err.to_string())?;
    fs::write(scratch.path().join(input), file).map_err(|err| err.to_string())?;
    for command in commands {
        let ran = Command::new("sh")
            .args(["-c", command])
            .current_dir(scratch.path())
            .output()
            .map_err(|err| format!("sh: {err}"))?;
        if !ran.status.success() {
            let said = String::from_utf8_lossy(&ran.stderr);
            return Err(format!("{command}: {}, {said}", ran.status));
        }
    }
    fs::read(scratch.path().join(output)).map_err(|err| format!("{output}: {err}"))
}

/// Check each of `rows`, as many at once as there are processors: a command is
/// a process that mostly starts and ends.
pub(super) fn for_each_at_once<T>(rows: &[T], check: impl Fn(&T) + Sync)
where
    T: Sync,
{
    let next = AtomicUsize::new(0);
    let workers = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(row) = rows.get(next.fetch_add(1, Ordering::Relaxed)) {
                    check(row);
                }
            });
        }
    });
}

/// The pixels a copy must hold, every one as it is here.
pub(super) enum Held<'pixels> {
    /// All it has.
    Whole(&'pixels Raster),
    /// Of a copy too large to decode whole, its size, and its corners and its
    /// middle.
    Regions((NonZeroU32, NonZeroU32), &'pixels [(CropRect, Raster); 5]),
}

/// A copy whose pixels were found to be the ones it must hold.
pub(super) struct Remedied {
    /// The file.
    pub file: Vec<u8>,
    /// The file, opened.
    pub master: Box<dyn Master>,
}

/// The copy that `remedy` makes of a `master`, its commands run as they are
/// printed. It leaves nothing to the operator, the copy needs no remedy of its
/// own, and its pixels are the ones `held`. `what` names the master where one
/// of these is not so.
pub(super) fn remedied(what: &str, master: &[u8], remedy: &Remedy, held: &Held<'_>) -> Remedied {
    assert_eq!(remedy.first, None, "{what}: the commands are enough");
    let Commands {
        input,
        in_order,
        output,
    } = remedy.commands.as_ref().expect("the remedy has commands");
    let file = run((input, master), in_order, output)
        .map_err(|err| format!("{what}: {err}"))
        .expect("each command succeeds");
    let mut copy = open_master(Cursor::new(file.clone()))
        .map_err(|err| format!("{what}: {err}"))
        .expect("the copy opens");
    assert_eq!(copy.advisories(), [], "{what}");
    match held {
        Held::Whole(pixels) => assert_same(what, &whole(copy.as_mut()), pixels),
        Held::Regions(size, regions) => {
            assert_eq!(copy.dimensions(), *size, "{what}");
            for (region, pixels) in *regions {
                let decoded = copy
                    .decode_crop(*region, (region.width, region.height))
                    .expect("the region decodes");
                assert_same(&format!("{what}, {region:?}"), &decoded, pixels);
            }
        }
    }
    Remedied { file, master: copy }
}

/// Check that the pixels of `copy` are those of `pixels`, every one. A gray one
/// is the colour whose three samples are its own: a gray JPEG is served in
/// three, and a gray TIFF in one.
fn assert_same(what: &str, copy: &Raster, pixels: &Raster) {
    let size = |raster: &Raster| (raster.width(), raster.height());
    assert_eq!(size(copy), size(pixels), "{what}");
    let colours = |raster: &Raster| -> Vec<[u8; 3]> {
        match raster.layout() {
            Layout::Gray8 => raster.data().iter().map(|gray| [*gray; 3]).collect(),
            Layout::Rgb8 => raster.data().as_chunks().0.to_vec(),
        }
    };
    let (made, right) = (colours(copy), colours(pixels));
    let other = made.iter().zip(&right).find(|(one, own)| one != own);
    assert_eq!(
        other, None,
        "{what}: a pixel of the copy, and the right one"
    );
}

/// The commands of a `remedy` alone, for a master of which what its words ask
/// for is done.
pub(super) fn after_the_words(remedy: &Remedy) -> Remedy {
    assert_ne!(remedy.first, None, "there are words");
    Remedy::commands(remedy.commands.clone().expect("and commands"))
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

/// The one piece of advice a master carries.
pub(super) fn advice_of(master: &dyn Master) -> Advice {
    let [advice] = <[Advice; 1]>::try_from(master.advisories()).expect("one piece of advice");
    advice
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
pub(crate) fn nonzero(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).expect("the value is not zero")
}

/// The ladder of a base and the images after it, each a width and a height,
/// or `None` when one of them is not a level.
fn ladder((width, height): (u32, u32), reduced: &[(u32, u32)]) -> Option<Ladder> {
    let mut ladder = Ladder::new((nonzero(width), nonzero(height)));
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
        width: nonzero(width),
        height: nonzero(height),
    };
    for &(region, output, level, mapped) in choices {
        assert_eq!(
            ladder.choose(crop(region), (nonzero(output.0), nonzero(output.1))),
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
    let ladder = Ladder::on_grid(origin, (nonzero(255), nonzero(191)), [nonzero(2)]);
    let level = ladder.level(1).expect("the half level is there");
    let crop = |[x, y, width, height]: Area| CropRect {
        x,
        y,
        width: nonzero(width),
        height: nonzero(height),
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
    let ladder = Ladder::on_grid((0, 0), (nonzero(255), nonzero(191)), [2, 4, 8].map(nonzero));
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
        width: nonzero(100),
        height: nonzero(100),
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
fn edge_within_refuses_outside_runs() {
    assert_eq!(edge_within(3, nonzero(4), 7), Some(7));
    assert_eq!(edge_within(3, nonzero(5), 7), None, "past the limit");
    assert_eq!(edge_within(1, NonZeroU32::MAX, u32::MAX), None, "past u32");
}

#[test]
fn the_whole_decode_ceiling_admits_its_own_size() {
    let ceiling = u32::try_from(MAX_RESIDENT_PIXELS).expect("the ceiling fits one side");
    let remedy = Remedy::commands(Commands::direct("in.png"));
    let guarded = |height| guard_resident_pixels(1, height, &remedy).map_err(|err| err.to_string());
    assert_eq!(guarded(ceiling), Ok(()));
    assert_eq!(
        guarded(ceiling.saturating_add(1)),
        Err(
            "limit exceeded: 1\u{d7}268435457 exceeds the whole-decode ceiling of 268435456 \
            pixels; masters this large must be pyramidal \u{2014} convert with: vips tiffsave \
            \"in.png[fail_on=warning]\" out.tif --tile --pyramid --compression deflate"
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
        tiff.decode_region(3, 0, 0, NonZeroU32::MIN, NonZeroU32::MIN)
            .map_err(|err| err.to_string()),
        Err("corrupt master: no level with IFD 3".to_owned())
    );
}

#[test]
fn an_image_with_no_pixels_is_refused() {
    let proven = |width, height| sides(width, height).map_err(|err| err.to_string());
    assert_eq!(proven(1, 1), Ok((nonzero(1), nonzero(1))));
    for (width, height) in [(0, 5), (5, 0), (0, 0)] {
        assert_eq!(
            proven(width, height),
            Err(format!(
                "corrupt master: the header declares {width}\u{d7}{height}, an image with no \
                pixels"
            ))
        );
    }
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
                first, then convert with: vips tiffsave \"in[fail_on=warning]\" out.tif --tile --pyramid \
                --compression deflate"
                    .to_owned()
            )
        );
    }
}

/// A TIFF of one image in one strip.
#[derive(Clone)]
struct Strip {
    /// What the samples of a pixel mean.
    color: PhotometricInterpretation,
    /// Bits to a sample.
    bits: u16,
    /// What kind of number a sample is.
    format: SampleFormat,
    /// Samples to a pixel.
    samples: u16,
    /// What each sample after the colour is.
    extra: Vec<u16>,
    /// How the file says the strip is compressed.
    compression: CompressionMethod,
    /// What the file says was done to the samples before that.
    predictor: Predictor,
    /// Width and height in pixels.
    size: (u16, u16),
    /// The strip, as it is written.
    data: Vec<u8>,
}

/// The kinds of a sample after the colour (`ExtraSamples`; TIFF 6.0, page
/// 31): one of no meaning, an alpha the colour is multiplied by, and one that
/// it is not.
const FURTHER: u16 = 0;
/// See [`FURTHER`].
const MULTIPLIED: u16 = 1;
/// See [`FURTHER`].
const ALPHA: u16 = 2;

impl Strip {
    /// An uncompressed image of 48×32 pixels that are all the same, in
    /// unsigned samples of 8 or of 16 `bits`.
    fn of(color: PhotometricInterpretation, bits: u16, pixel: &[u16], extra: &[u16]) -> Self {
        let bytes: Vec<u8> = pixel
            .iter()
            .map(|sample| sample.to_le_bytes())
            .flat_map(|[low, high]| iter::once(low).chain((bits == 16).then_some(high)))
            .collect();
        Self {
            color,
            bits,
            format: SampleFormat::Uint,
            samples: pixel.len().try_into().expect("a few samples"),
            extra: extra.to_vec(),
            compression: CompressionMethod::None,
            predictor: Predictor::None,
            size: (48, 32),
            data: bytes.repeat(48 * 32),
        }
    }

    /// The TIFF file.
    fn file(&self) -> Vec<u8> {
        let mut file = Cursor::new(Vec::new());
        self.write(&mut file).expect("the TIFF encodes");
        file.into_inner()
    }

    /// # Errors
    ///
    /// The encoder refuses a value it is given.
    fn write(&self, file: &mut Cursor<Vec<u8>>) -> TiffResult<()> {
        let mut encoder = TiffEncoder::new(file)?;
        let mut directory = encoder.image_directory()?;
        let offset = u32::try_from(directory.write_data(self.data.as_slice())?)?;
        let per_sample = |value| vec![value; self.samples.into()];
        for (tag, values) in [
            (Tag::ImageWidth, vec![self.size.0]),
            (Tag::ImageLength, vec![self.size.1]),
            (Tag::RowsPerStrip, vec![self.size.1]),
            (Tag::BitsPerSample, per_sample(self.bits)),
            (Tag::SampleFormat, per_sample(self.format.to_u16())),
            (Tag::Compression, vec![self.compression.to_u16()]),
            (Tag::Predictor, vec![self.predictor.to_u16()]),
            (Tag::PhotometricInterpretation, vec![self.color.to_u16()]),
            (Tag::SamplesPerPixel, vec![self.samples]),
            (Tag::ExtraSamples, self.extra.clone()),
            (Tag::ColorMap, self.palette()),
            // Read for YCbCr alone: what `encode` gives a JPEG, two by two,
            // and chroma at full resolution.
            (
                Tag::ChromaSubsampling,
                vec![
                    if self.compression == CompressionMethod::None {
                        1
                    } else {
                        2
                    };
                    2
                ],
            ),
        ] {
            if !values.is_empty() {
                directory.write_tag(tag, values.as_slice())?;
            }
        }
        directory.write_tag(Tag::StripOffsets, offset)?;
        directory.write_tag(Tag::StripByteCounts, u32::try_from(self.data.len())?)?;
        directory.finish()
    }

    /// The same image, its samples predicted as `predictor` says and then
    /// compressed.
    fn compressed(&self, compression: CompressionMethod, predictor: Predictor) -> Self {
        let row = self.data.len().checked_div(32).expect("there are 32 rows");
        let bytes: Vec<u8> = self
            .data
            .chunks(row)
            .flat_map(|bytes| match (predictor, self.bits) {
                (Predictor::Horizontal, 16) => {
                    let (pairs, _) = bytes.as_chunks();
                    let samples: Vec<_> = pairs.iter().copied().map(u16::from_le_bytes).collect();
                    let steps = self.steps(&samples, u16::wrapping_sub);
                    steps.into_iter().flat_map(u16::to_le_bytes).collect()
                }
                (Predictor::Horizontal, _) => self.steps(bytes, u8::wrapping_sub),
                (Predictor::FloatingPoint, _) => {
                    // The highest byte of every sample, then the next of each.
                    let (samples, _) = bytes.as_chunks::<4>();
                    let apart: Vec<_> = [3, 2, 1, 0]
                        .into_iter()
                        .flat_map(|place| {
                            samples.iter().filter_map(move |sample| sample.get(place))
                        })
                        .copied()
                        .collect();
                    self.steps(&apart, u8::wrapping_sub)
                }
                _ => bytes.to_vec(),
            })
            .collect();
        Self {
            compression,
            predictor,
            data: packed(&bytes, row, compression),
            ..self.clone()
        }
    }

    /// Each value of a row less the one a whole pixel before it, the first
    /// pixel's as they are.
    fn steps<T>(&self, row: &[T], less: fn(T, T) -> T) -> Vec<T>
    where
        T: Copy + Default,
    {
        let before = iter::repeat_n(T::default(), self.samples.into()).chain(row.iter().copied());
        row.iter()
            .zip(before)
            .map(|(value, earlier)| less(*value, earlier))
            .collect()
    }

    /// The palette of an image that has one. The red of a colour is its
    /// number, its green all the bits the number lacks, and its blue the bits
    /// of the number in reverse.
    fn palette(&self) -> Vec<u16> {
        if self.color != PhotometricInterpretation::RGBPalette {
            return Vec::new();
        }
        let columns: [fn(u8) -> u8; 3] = [|red| red, |lacking| !lacking, u8::reverse_bits];
        let colours = 2_usize.saturating_pow(self.bits.into());
        columns
            .into_iter()
            .flat_map(|column| (0..=u8::MAX).cycle().take(colours).map(column))
            .map(wide)
            .collect()
    }
}

/// An 8-bit sample at 16 bits.
fn wide(sample: u8) -> u16 {
    u16::from_le_bytes([sample, sample])
}

/// The refusal a TIFF is met with.
fn refused(file: &[u8]) -> CodecError {
    open_master(Cursor::new(file.to_vec()))
        .map(|master| master.dimensions())
        .expect_err("the master is refused")
}

/// An image of this `size` whose samples are `data`, one or three to a pixel.
fn raster((width, height): (u16, u16), data: Vec<u8>) -> Raster {
    let pixels = usize::from(width).saturating_mul(height.into());
    let layout = if data.len() == pixels {
        Layout::Gray8
    } else {
        Layout::Rgb8
    };
    Raster::new(width.into(), height.into(), layout, data).expect("it is whole")
}

/// An image of this `size` whose every pixel is `colour`.
fn flat(size: (u16, u16), colour: &[u8]) -> Raster {
    let pixels = usize::from(size.0).saturating_mul(size.1.into());
    raster(size, colour.repeat(pixels))
}

/// The copy that the commands of a TIFF's refusal make, whose pixels are these.
fn copy_of(what: &str, file: &[u8], pixels: &Raster) -> Remedied {
    remedied(what, file, &remedy_of(refused(file)), &Held::Whole(pixels))
}

/// A kind of TIFF, as an image of it, and the colour of every pixel of the copy
/// its refusal's commands make.
type Kind = (Strip, Vec<u8>);

/// A [`Kind`] whose image is [`Strip::of`] a colour, a pixel and the kinds of
/// its further samples.
type Row = (
    PhotometricInterpretation,
    &'static [u16],
    &'static [u16],
    &'static [u8],
);

/// The kind of a `row` in samples of so many `bits`.
fn kind(bits: u16, (color, pixel, extra, seen): Row) -> Kind {
    (Strip::of(color, bits, pixel, extra), seen.to_vec())
}

/// Gray and RGB, whose samples no step changes but to lay them over white. Of
/// samples up to `w`, one `s` of alpha `a` is then w - (w - s) × a / w, and one
/// that is multiplied by its alpha already is w - a + s, each rounded to the
/// nearest.
///
/// Each row is a kind of 8 bits, with `w` 255, and one of 16, with `w` 65535
/// and every sample its 8-bit one times 257. A sample of 16 bits is seen as its
/// high byte, which may be one more than the 8-bit answer.
fn gray_and_rgb() -> Vec<Kind> {
    use PhotometricInterpretation::{BlackIsZero, RGB, WhiteIsZero};
    let rows: [(Row, &[u8]); 17] = [
        ((BlackIsZero, &[200], &[], &[200]), &[200]),
        ((BlackIsZero, &[200, 128], &[ALPHA], &[227]), &[228]),
        ((BlackIsZero, &[100, 128], &[MULTIPLIED], &[227]), &[227]),
        (
            (BlackIsZero, &[100, 128, 9], &[MULTIPLIED, FURTHER], &[227]),
            &[227],
        ),
        ((BlackIsZero, &[200, 9], &[FURTHER], &[200]), &[200]),
        (
            (BlackIsZero, &[200, 128, 9], &[ALPHA, FURTHER], &[227]),
            &[228],
        ),
        ((WhiteIsZero, &[200], &[], &[55]), &[55]),
        ((WhiteIsZero, &[200, 128], &[ALPHA], &[155]), &[155]),
        ((WhiteIsZero, &[200, 9], &[FURTHER], &[55]), &[55]),
        (
            (WhiteIsZero, &[200, 128, 9], &[ALPHA, FURTHER], &[155]),
            &[155],
        ),
        (
            (RGB, &[200, 100, 50], &[], &[200, 100, 50]),
            &[200, 100, 50],
        ),
        (
            (RGB, &[200, 100, 50, 128], &[ALPHA], &[227, 177, 152]),
            &[228, 177, 152],
        ),
        (
            (RGB, &[100, 50, 25, 128], &[MULTIPLIED], &[227, 177, 152]),
            &[227, 177, 152],
        ),
        (
            (RGB, &[200, 100, 50, 9], &[FURTHER], &[200, 100, 50]),
            &[200, 100, 50],
        ),
        (
            (
                RGB,
                &[200, 100, 50, 128, 9],
                &[ALPHA, FURTHER],
                &[227, 177, 152],
            ),
            &[228, 177, 152],
        ),
        (
            (
                RGB,
                &[100, 50, 25, 128, 9],
                &[MULTIPLIED, FURTHER],
                &[227, 177, 152],
            ),
            &[227, 177, 152],
        ),
        (
            (
                RGB,
                &[200, 100, 50, 9, 9],
                &[FURTHER, FURTHER],
                &[200, 100, 50],
            ),
            &[200, 100, 50],
        ),
    ];
    let both = rows.map(|(row, seen_at_16)| {
        let (color, pixel, extra, _) = row;
        let deep: Vec<_> = pixel
            .iter()
            .map(|sample| wide(sample.to_le_bytes()[0]))
            .collect();
        let at_16 = (Strip::of(color, 16, &deep, extra), seen_at_16.to_vec());
        [kind(8, row), at_16]
    });
    both.into_iter().flatten().collect()
}

/// Images of fewer bits, and those of a palette, each of one byte repeated.
fn of_few_bits() -> Vec<Kind> {
    use PhotometricInterpretation::{BlackIsZero, RGBPalette, WhiteIsZero};
    let rows = [
        (BlackIsZero, 1, 0b1111_1111, 192, &[255][..]),
        (WhiteIsZero, 1, 0b1111_1111, 192, &[0]),
        (BlackIsZero, 2, 0b1010_1010, 384, &[170]),
        (WhiteIsZero, 2, 0b1010_1010, 384, &[85]),
        (BlackIsZero, 4, 0b0010_0010, 768, &[34]),
        (WhiteIsZero, 4, 0b0010_0010, 768, &[221]),
        (RGBPalette, 1, 0b1111_1111, 192, &[1, 254, 128]),
        (RGBPalette, 2, 0b1010_1010, 384, &[2, 253, 64]),
        (RGBPalette, 4, 0b0010_0010, 768, &[2, 253, 64]),
        (RGBPalette, 8, 0b0000_0010, 1536, &[2, 253, 64]),
    ];
    rows.map(|(color, bits, byte, length, seen)| {
        let strip = Strip {
            data: vec![byte; length],
            ..Strip::of(color, bits, &[0], &[])
        };
        (strip, seen.to_vec())
    })
    .into()
}

/// CMYK. What `vips colourspace` makes of it, and of the Lab kinds, is that of
/// libvips 8.19.0: a version that makes another colour fails here until this
/// one is recorded again. One with alpha is that colour laid over white, as in
/// [`gray_and_rgb`].
fn of_ink() -> Vec<Kind> {
    use PhotometricInterpretation::CMYK;
    let at_8_bits: [Row; 6] = [
        (CMYK, &[10, 60, 110, 20], &[], &[224, 176, 136]),
        (CMYK, &[10, 60, 110, 20, 9], &[FURTHER], &[224, 176, 136]),
        (CMYK, &[10, 60, 110, 20, 128], &[ALPHA], &[239, 215, 195]),
        (CMYK, &[5, 30, 55, 10, 128], &[MULTIPLIED], &[239, 215, 195]),
        (
            CMYK,
            &[10, 60, 110, 20, 128, 9],
            &[ALPHA, FURTHER],
            &[239, 215, 195],
        ),
        (
            CMYK,
            &[5, 30, 55, 10, 128, 9],
            &[MULTIPLIED, FURTHER],
            &[239, 215, 195],
        ),
    ];
    let at_16_bits: [Row; 2] = [
        (CMYK, &[2570, 15_420, 28_270, 5140], &[], &[224, 176, 136]),
        (
            CMYK,
            &[2570, 15_420, 28_270, 5140, 9],
            &[FURTHER],
            &[224, 176, 136],
        ),
    ];
    let deep = at_16_bits.map(|row| kind(16, row));
    at_8_bits
        .map(|row| kind(8, row))
        .into_iter()
        .chain(deep)
        .collect()
}

/// Lab in its several numbers, see [`of_ink`].
fn of_lab() -> Vec<Kind> {
    use PhotometricInterpretation::{CIELab, IccLab};
    // L 39.2, a 40 and b -56, then L 45.8, a 11.7 and b -21.6.
    let violet: Row = (CIELab, &[100, 40, 200], &[], &[100, 71, 185]);
    let slate: Row = (CIELab, &[30_000, 3000, 60_000], &[], &[109, 104, 145]);
    let signed = |(strip, seen)| {
        let format = SampleFormat::Int;
        (Strip { format, ..strip }, seen)
    };
    let of_float = |pixel: &[f32], extra: &[u16]| {
        let bytes: Vec<_> = pixel
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let strip = Strip {
            bits: 32,
            format: SampleFormat::IEEEFP,
            data: bytes.repeat(48 * 32),
            ..Strip::of(CIELab, 8, &vec![0; pixel.len()], extra)
        };
        (strip, vec![101, 71, 185])
    };
    let violet_and_more: Row = (CIELab, &[100, 40, 200, 9], &[FURTHER], &[101, 71, 185]);
    let slate_and_more: Row = (
        CIELab,
        &[30_000, 3000, 60_000, 9],
        &[FURTHER],
        &[109, 104, 145],
    );
    vec![
        kind(8, violet),
        kind(8, violet_and_more),
        signed(kind(8, violet)),
        signed(kind(8, violet_and_more)),
        kind(16, slate),
        kind(16, slate_and_more),
        signed(kind(16, slate)),
        signed(kind(16, slate_and_more)),
        of_float(&[39.2, 40.0, -56.0], &[]),
        of_float(&[39.2, 40.0, -56.0, 9.0], &[FURTHER]),
        kind(
            8,
            (CIELab, &[100, 40, 200, 128], &[ALPHA], &[178, 163, 220]),
        ),
        // The first colour again, the zero of its a and b at 128.
        kind(8, (IccLab, &[100, 168, 72], &[], &[101, 71, 185])),
    ]
}

/// Lab with alpha, which its own steps read, at more alphas than the one of
/// [`of_lab`]: its 101, 71 and 185 laid over white, as in [`gray_and_rgb`].
fn of_lab_over_white() -> Vec<Kind> {
    use PhotometricInterpretation::CIELab;
    let rows: [Row; 6] = [
        (CIELab, &[100, 40, 200, 255], &[ALPHA], &[101, 71, 185]),
        (CIELab, &[100, 40, 200, 200], &[ALPHA], &[134, 111, 200]),
        (CIELab, &[100, 40, 200, 127], &[ALPHA], &[178, 163, 220]),
        (CIELab, &[100, 40, 200, 100], &[ALPHA], &[195, 183, 228]),
        (CIELab, &[100, 40, 200, 1], &[ALPHA], &[254, 254, 255]),
        (CIELab, &[100, 40, 200, 0], &[ALPHA], &[255, 255, 255]),
    ];
    rows.map(|row| kind(8, row)).into()
}

/// `bytes`, 32 rows of so many bytes each, compressed.
fn packed(bytes: &[u8], row: usize, compression: CompressionMethod) -> Vec<u8> {
    if compression == CompressionMethod::ZSTD {
        return packed_by_vips(bytes, row);
    }
    let mut stream = Vec::new();
    if compression == CompressionMethod::LZW {
        Lzw.write_to(&mut stream, bytes)
    } else if compression == CompressionMethod::PackBits {
        Packbits.write_to(&mut stream, bytes)
    } else {
        Deflate::default().write_to(&mut stream, bytes)
    }
    .expect("the bytes compress");
    stream
}

/// `bytes` compressed with Zstandard: the strip of a gray image that vips is
/// told to write, whose rows are of so many bytes.
fn packed_by_vips(bytes: &[u8], row: usize) -> Vec<u8> {
    let gray = Strip {
        size: (row.try_into().expect("a short row"), 32),
        data: bytes.to_vec(),
        ..Strip::of(PhotometricInterpretation::BlackIsZero, 8, &[0], &[])
    };
    let command = "vips tiffsave in.tif made.tif --compression zstd --predictor none";
    let file =
        run(("in.tif", &gray.file()), &[command.to_owned()], "made.tif").expect("it is made");
    let mut decoder = Decoder::new(Cursor::new(&file)).expect("it is a TIFF");
    let [start, length] = [Tag::StripOffsets, Tag::StripByteCounts].map(|tag| {
        decoder
            .get_tag_unsigned::<usize>(tag)
            .expect("there is one strip")
    });
    let strip = file.iter().skip(start).take(length);
    strip.copied().collect()
}

/// Every lossless compression a kind may be named in, with each predictor
/// that fits its samples.
fn lossless(strip: &Strip) -> Vec<(CompressionMethod, Predictor)> {
    let fitting = match (strip.format, strip.bits) {
        (SampleFormat::IEEEFP, _) => Some(Predictor::FloatingPoint),
        (_, 8 | 16) => Some(Predictor::Horizontal),
        _ => None,
    };
    let predicted = [
        CompressionMethod::LZW,
        CompressionMethod::Deflate,
        CompressionMethod::OldDeflate,
        CompressionMethod::ZSTD,
    ];
    let both = predicted.into_iter().flat_map(|compression| {
        iter::once(Predictor::None)
            .chain(fitting)
            .map(move |predictor| (compression, predictor))
    });
    both.chain([(CompressionMethod::PackBits, Predictor::None)])
        .collect()
}

/// Check that the commands of an image's refusal make a copy of `colour`.
fn assert_copied(strip: &Strip, colour: &[u8]) {
    let what = format!(
        "{:?}, {} samples of {} {:?} bits, {:?}, {:?} with {:?}",
        strip.color,
        strip.samples,
        strip.bits,
        strip.format,
        strip.extra,
        strip.compression,
        strip.predictor
    );
    copy_of(&what, &strip.file(), &flat(strip.size, colour));
}

#[test]
fn a_refusals_commands_make_a_servable_copy() {
    let kinds = [gray_and_rgb(), of_few_bits(), of_ink(), of_lab()].concat();
    let more = of_lab_over_white();
    let mut rows: Vec<_> = more
        .iter()
        .map(|(strip, colour)| (strip, None, colour))
        .collect();
    for (strip, colour) in &kinds {
        rows.push((strip, None, colour));
        for how in lossless(strip) {
            rows.push((strip, Some(how), colour));
        }
    }
    for_each_at_once(&rows, |(strip, how, colour)| {
        let made = how.map(|(compression, predictor)| strip.compressed(compression, predictor));
        assert_copied(made.as_ref().unwrap_or(strip), colour);
    });
}

/// Images whose kind is named in a lossy compression or in fax, that
/// compression as `vips tiffsave` is told it, and the pixels it keeps.
fn lossy_or_fax() -> [(Strip, &'static str, Raster); 7] {
    use PhotometricInterpretation::{BlackIsZero, CMYK, RGB};
    // Every byte there is, over and over.
    let bytes = |count| (0..=u8::MAX).cycle().take(count);
    let bitonal = Strip {
        data: bytes(192).collect(),
        ..Strip::of(BlackIsZero, 1, &[0], &[])
    };
    let black_or_white = bytes(192)
        .flat_map(|byte| (0_i32..8_i32).map(move |place| byte << place >= 128))
        .map(|is_white| if is_white { 255 } else { 0 });
    let varied = Strip {
        data: bytes(48 * 32 * 3).collect(),
        ..Strip::of(RGB, 8, &[0, 0, 0], &[])
    };
    let size = bitonal.size;
    // A JPEG encoder keeps each of these colours.
    let colour = Strip::of(RGB, 8, &[200, 100, 50], &[]);
    let orange = flat(size, &[200, 100, 50]);
    // libvips writes JPEG 2000 as luma and chroma, though the file says RGB,
    // and here as 147, 180 and 30. The image is as large as its tile, for the
    // encoder blurs an edge inside one.
    let whole_tile = (64, 64);
    let blue = Strip {
        size: whole_tile,
        data: [10, 200, 240].repeat(64 * 64),
        ..Strip::of(RGB, 8, &[10, 200, 240], &[])
    };
    [
        (
            bitonal,
            "ccittfax4 --bitdepth 1",
            raster(size, black_or_white.collect()),
        ),
        (
            Strip::of(BlackIsZero, 8, &[200], &[]),
            "jpeg",
            flat(size, &[200]),
        ),
        (colour.clone(), "jpeg", orange.clone()),
        (colour, "jpeg --rgbjpeg", orange),
        (
            Strip::of(CMYK, 8, &[10, 60, 110, 20], &[]),
            "jpeg",
            flat(size, &[224, 176, 136]),
        ),
        (varied.clone(), "webp --lossless", raster(size, varied.data)),
        (
            blue,
            "jp2k --Q 100 --tile --tile-width 64 --tile-height 64",
            flat(whole_tile, &rgb_of([147, 180, 30])),
        ),
    ]
}

#[test]
fn a_kind_is_converted_from_each_lossy_compression_or_fax_it_is_named_in() {
    for_each_at_once(&lossy_or_fax(), |(strip, compression, pixels)| {
        let command = format!("vips tiffsave in.tif made.tif --compression {compression}");
        let file = run(("in.tif", &strip.file()), &[command], "made.tif").expect("it is made");
        copy_of(compression, &file, pixels);
        if strip.color == PhotometricInterpretation::BlackIsZero {
            // The same stream, its zero said to be white.
            let white = retagged(file, Tag::PhotometricInterpretation, &[1, 0], &[0, 0]);
            let inverse = pixels.data().iter().map(|sample| !sample).collect();
            let what = format!("{compression}, 0 as white");
            copy_of(&what, &white, &raster(strip.size, inverse));
        }
    });
}

/// `file` with the numbers of a `tag`, which its entry holds, changed from
/// `before` to `after`.
fn retagged(mut file: Vec<u8>, tag: Tag, before: &[u8], after: &[u8]) -> Vec<u8> {
    let name = tag.to_u16().to_le_bytes();
    let entry = file
        .windows(12)
        .position(|entry| {
            entry.starts_with(&name)
                && entry
                    .get(3..8)
                    .is_some_and(|rest| matches!(rest, [0, 1 | 2, 0, 0, 0]))
                && entry
                    .get(8..)
                    .is_some_and(|value| value.starts_with(before))
        })
        .expect("the file has the tag");
    let value = file.iter_mut().skip(entry).skip(8);
    for (byte, new) in value.zip(after) {
        *byte = *new;
    }
    file
}

/// The TIFF file of `images`.
fn file_of(images: &[TiledImage]) -> Vec<u8> {
    tiled_tiff(images).expect("the TIFF encodes")
}

/// A TIFF of a CMYK image whose every pixel is 10, 60, 110 and 20, in tiles
/// whose bytes are compressed.
fn cmyk(size: (u16, u16), tile: (u16, u16), planes: PlanarConfiguration) -> Vec<u8> {
    let count = |(width, height): (u16, u16)| {
        let pixels = pixel_count(width.into(), height.into());
        usize::try_from(pixels).expect("it fits in memory")
    };
    let tiles = count((size.0.div_ceil(tile.0), size.1.div_ceil(tile.1)));
    let held: &[&[u8]] = if planes == PlanarConfiguration::Planar {
        &[&[10], &[60], &[110], &[20]]
    } else {
        &[&[10, 60, 110, 20]]
    };
    let compressed = held.iter().map(|samples| {
        let mut stream = Vec::new();
        Deflate::default()
            .write_to(&mut stream, &samples.repeat(count(tile)))
            .expect("the tile compresses");
        stream
    });
    file_of(&[TiledImage {
        size,
        tile,
        color: PhotometricInterpretation::CMYK,
        samples: 4,
        planes,
        compression: CompressionMethod::Deflate,
        tiles: compressed.flat_map(|stream| vec![stream; tiles]).collect(),
        ..TiledImage::gray((16, 16), |_, _| 0)
    }])
}

/// What a TIFF is told when no test shows that commands alone keep its pixels.
fn told_in_words() -> Remedy {
    remedy_of(outside_the_matrix("a TIFF", TIFF_INPUT))
}

/// Check that a TIFF is told to be made plain first, and then the commands that
/// [`the_command_after_the_words_is_run`] runs.
fn assert_told_in_words(file: &[u8], what: &str) {
    assert_eq!(remedy_of(refused(file)), told_in_words(), "{what}");
}

/// Files of kinds that are named, but not as these are compressed, and what
/// each is.
fn unproven_compressions() -> Vec<(Vec<u8>, String)> {
    use PhotometricInterpretation::{BlackIsZero, CIELab, RGB, YCbCr};
    let mut files = Vec::new();
    // A file needs no more than the tag, for it is refused by its header.
    let old_jpeg = CompressionMethod::JPEG;
    let unknown = CompressionMethod::from_u16_exhaustive(65_000);
    // JPEG 2000: libvips's number, then Aperio's two.
    let [jpeg_2000, aperio_ycc, aperio_rgb] =
        [33_004, 33_003, 33_005].map(CompressionMethod::from_u16_exhaustive);
    for (color, bits, pixel, extra, compression) in [
        (YCbCr, 8, &[0, 0, 0][..], &[][..], old_jpeg),
        (BlackIsZero, 8, &[0], &[], old_jpeg),
        (RGB, 8, &[0, 0, 0], &[], unknown),
        (RGB, 8, &[0, 0, 0], &[], aperio_ycc),
        (RGB, 8, &[0, 0, 0], &[], aperio_rgb),
        (RGB, 16, &[0, 0, 0], &[], jpeg_2000),
        (RGB, 8, &[0, 0, 0, 0], &[ALPHA], jpeg_2000),
        (BlackIsZero, 8, &[0], &[], jpeg_2000),
        (RGB, 8, &[0, 0, 0], &[], CompressionMethod::Fax4),
        (BlackIsZero, 8, &[0], &[], CompressionMethod::Fax4),
        (
            RGB,
            8,
            &[0, 0, 0, 0],
            &[ALPHA],
            CompressionMethod::ModernJPEG,
        ),
        (CIELab, 8, &[0, 0, 0], &[], CompressionMethod::ModernJPEG),
        (BlackIsZero, 16, &[0], &[], CompressionMethod::ModernJPEG),
        (RGB, 16, &[0, 0, 0], &[], CompressionMethod::ModernJPEG),
        (BlackIsZero, 8, &[0], &[], CompressionMethod::WebP),
        (RGB, 16, &[0, 0, 0], &[], CompressionMethod::WebP),
        (RGB, 8, &[0, 0, 0, 0], &[ALPHA], CompressionMethod::WebP),
    ] {
        let strip = Strip {
            compression,
            ..Strip::of(color, bits, pixel, extra)
        };
        let what = format!("{color:?}, {} samples, {compression:?}", pixel.len());
        files.push((strip.file(), what));
    }
    for bits in [1, 2, 4] {
        for (compression, predictor) in [
            (CompressionMethod::ModernJPEG, Predictor::None),
            (CompressionMethod::LZW, Predictor::Horizontal),
        ] {
            let strip = Strip {
                bits,
                compression,
                predictor,
                ..Strip::of(BlackIsZero, 8, &[0], &[])
            };
            let what = format!("{bits} bits, {compression:?}, {predictor:?}");
            files.push((strip.file(), what));
        }
    }
    // A predictor that does not fit the samples, or a compression with none.
    for (bits, format, compression, predictor) in [
        (
            8,
            SampleFormat::Uint,
            CompressionMethod::Deflate,
            Predictor::FloatingPoint,
        ),
        (
            32,
            SampleFormat::IEEEFP,
            CompressionMethod::Deflate,
            Predictor::Horizontal,
        ),
        (
            8,
            SampleFormat::Uint,
            CompressionMethod::None,
            Predictor::Horizontal,
        ),
        (
            8,
            SampleFormat::Uint,
            CompressionMethod::PackBits,
            Predictor::Horizontal,
        ),
    ] {
        let strip = Strip {
            bits,
            format,
            compression,
            predictor,
            ..Strip::of(CIELab, 8, &[0, 0, 0], &[])
        };
        let what = format!("{bits} {format:?} bits, {compression:?}, {predictor:?}");
        files.push((strip.file(), what));
    }
    let tile = file_of(&[TiledImage {
        color: YCbCr,
        samples: 3,
        compression: old_jpeg,
        tiles: vec![Vec::new()],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }]);
    files.push((tile, "old-style JPEG in a tile".to_owned()));
    files
}

#[test]
fn a_kind_with_no_proven_conversion_is_told_in_words() {
    use PhotometricInterpretation::{
        CIELab, CMYK, IccLab, ItuLab, RGB, RGBPalette, WhiteIsZero, YCbCr,
    };
    let rows = [
        (ItuLab, 8, &[100, 168, 72][..], &[][..]),
        (IccLab, 16, &[25_700, 43_176, 18_504], &[]),
        (IccLab, 8, &[100, 168, 72, 200], &[ALPHA]),
        (CIELab, 16, &[30_000, 3000, 60_000, 51_400], &[ALPHA]),
        // libvips makes these white.
        (CIELab, 8, &[50, 20, 228, 128], &[MULTIPLIED]),
        (WhiteIsZero, 8, &[100, 128], &[MULTIPLIED]),
        (WhiteIsZero, 8, &[100, 128, 9], &[MULTIPLIED, FURTHER]),
        (WhiteIsZero, 16, &[25_700, 32_896], &[MULTIPLIED]),
        // The alpha is not the first sample after the colour, or not alone.
        (RGB, 8, &[200, 100, 50, 9, 128], &[FURTHER, ALPHA]),
        (RGB, 8, &[200, 100, 50, 9, 128], &[FURTHER, MULTIPLIED]),
        (RGB, 8, &[200, 100, 50, 128, 128], &[ALPHA, ALPHA]),
        (CIELab, 8, &[100, 40, 200, 200, 9], &[ALPHA, FURTHER]),
        // `vips colourspace` takes any 16-bit alpha for an opaque one.
        (CMYK, 16, &[2570, 15_420, 28_270, 5140, 32_896], &[ALPHA]),
        // libvips takes luma and chroma for RGB.
        (YCbCr, 8, &[100, 90, 200], &[]),
        (YCbCr, 16, &[25_700, 23_130, 51_400], &[]),
        // The file does not say what the last sample is.
        (RGB, 8, &[200, 100, 50, 128], &[]),
        (RGB, 8, &[200, 100, 50, 128, 9], &[ALPHA]),
        (RGBPalette, 8, &[2, 9], &[FURTHER]),
        (RGBPalette, 16, &[2], &[]),
        (RGB, 4, &[2, 2, 2], &[]),
        (RGB, 12, &[2, 2, 2], &[]),
    ];
    for (color, bits, pixel, extra) in rows {
        let file = Strip::of(color, bits, pixel, extra).file();
        assert_told_in_words(&file, &format!("{color:?}, {bits} bits, {extra:?}"));
    }
    for format in [SampleFormat::Int, SampleFormat::IEEEFP] {
        let strip = Strip {
            format,
            ..Strip::of(RGB, 16, &[1, 2, 3], &[])
        };
        assert_told_in_words(&strip.file(), &format!("{format:?}"));
    }
    for (file, what) in unproven_compressions() {
        assert_told_in_words(&file, &what);
    }
    assert_told_in_words(&half_chroma(), "subsampled chroma, no JPEG");
}

/// An RGB image of 48×32 pixels as it is served, a TIFF of it in one strip, and
/// one of it in tiles. No two rows or columns next to each other are alike, nor
/// two channels.
fn plain_rgb() -> (Raster, [Vec<u8>; 2]) {
    let sample = |channel: u8| move |x: u16, y: u16| (x ^ y).to_le_bytes()[0].wrapping_mul(channel);
    let [reds, greens, blues] =
        [3, 5, 7].map(|channel| TiledImage::gray((48, 32), sample(channel)));
    let tiles = reds.tiles.iter().zip(&greens.tiles).zip(&blues.tiles);
    let in_tiles = TiledImage {
        color: PhotometricInterpretation::RGB,
        samples: 3,
        tiles: tiles
            .map(|((red, green), blue)| interleaved([red, green, blue].map(Vec::clone)))
            .collect(),
        ..TiledImage::gray((48, 32), |_, _| 0)
    };
    let data: Vec<u8> = (0..32)
        .flat_map(|y| (0..48).map(move |x| (x, y)))
        .flat_map(|(x, y)| [3, 5, 7].map(|channel| sample(channel)(x, y)))
        .collect();
    let strip = Strip {
        data: data.clone(),
        ..Strip::of(PhotometricInterpretation::RGB, 8, &[0, 0, 0], &[])
    };
    (raster((48, 32), data), [strip.file(), file_of(&[in_tiles])])
}

/// The gray twin of [`plain_rgb`].
fn plain_gray() -> (Raster, [Vec<u8>; 2]) {
    let sample = |x: u16, y: u16| (x ^ y).to_le_bytes()[0];
    let data: Vec<u8> = (0..32)
        .flat_map(|y| (0..48).map(move |x| sample(x, y)))
        .collect();
    let strip = Strip {
        data: data.clone(),
        ..Strip::of(PhotometricInterpretation::BlackIsZero, 8, &[0], &[])
    };
    let tiled = TiledImage::gray((48, 32), sample);
    (raster((48, 32), data), [strip.file(), file_of(&[tiled])])
}

#[test]
fn the_command_after_the_words_is_run() {
    use PlanarConfiguration::{Chunky, Planar};
    let told = told_in_words();
    assert_eq!(told.first, Some(MADE_PLAIN));
    for (pixels, files) in [plain_gray(), plain_rgb()] {
        for (file, stored) in files.iter().zip(["in a strip", "in tiles"]) {
            let what = format!("8-bit {:?} {stored}", pixels.layout());
            let held = Held::Whole(&pixels);
            remedied(&what, file, &after_the_words(&told), &held);
        }
    }

    // The layout alone is in the way of these: planes, and tiles too large.
    let size = (100, 90);
    let stored_anew = cmyk(size, (256, 256), Chunky);
    let pixels = flat(size, &[224, 176, 136]);
    for (tile, planes) in [((128, 128), Planar), ((8192, 8192), Chunky)] {
        let remedy = remedy_of(refused(&cmyk(size, tile, planes)));
        assert_eq!(remedy.first, Some(STORED_PLAINLY), "{planes:?}");
        let what = format!("CMYK from {planes:?} tiles of {tile:?}");
        let held = Held::Whole(&pixels);
        remedied(&what, &stored_anew, &after_the_words(&remedy), &held);
    }
}

/// A TIFF whose luma is 100 and whose chroma, 90 and 200, is stored once to
/// every two by two pixels, in a tile that no JPEG compresses.
fn half_chroma() -> Vec<u8> {
    let file = file_of(&[TiledImage {
        tile: (32, 32),
        color: PhotometricInterpretation::YCbCr,
        samples: 3,
        tiles: vec![[100, 100, 100, 100, 90, 200].repeat(256)],
        ..TiledImage::gray((32, 32), |_, _| 0)
    }]);
    retagged(file, Tag::ChromaSubsampling, &[1, 0, 1, 0], &[2, 0, 2, 0])
}

#[test]
fn a_predictor_of_no_known_number_is_corrupt_and_told_no_command() {
    let strip = Strip::of(PhotometricInterpretation::RGB, 8, &[200, 100, 50], &[]);
    let file = retagged(strip.file(), Tag::Predictor, &[1, 0], &[5, 0]);
    let refusal = refused(&file);
    assert_eq!(
        refusal.to_string(),
        "corrupt master: format error: unknown predictor \u{201c}5\u{201d} encountered"
    );
}

#[test]
fn the_words_follow_what_libvips_reads_of_a_layout() {
    use PlanarConfiguration::{Chunky, Planar};
    for (size, read, unread) in [
        // A side over twice the image's longer one, rounded up to 256.
        ((100, 90), (256, 256), (272, 272)),
        ((90, 100), (256, 16), (272, 16)),
        ((700, 500), (1536, 1536), (1552, 1552)),
        ((500, 700), (16, 1536), (16, 1552)),
        // A side over 8192.
        ((5000, 16), (8192, 16), (8208, 16)),
        // A side that is not a multiple of 16.
        ((100, 90), (32, 32), (24, 24)),
        ((100, 90), (32, 32), (24, 32)),
        ((100, 90), (32, 32), (32, 24)),
        // 99,999,744 bytes to a tile, and 100,320,256: no CMYK tile of sides
        // that are multiples of 16 has 100,000,000.
        ((2600, 2600), (5008, 4992), (5008, 5008)),
    ] {
        let file = cmyk(size, read, Chunky);
        let commands = remedy_of(refused(&file));
        let what = format!("{size:?} in {read:?}");
        let held = flat(size, &[224, 176, 136]);
        remedied(&what, &file, &commands, &Held::Whole(&held));
        // Stored anew, it is still CMYK, and takes the same commands.
        let remedy = remedy_of(refused(&cmyk(size, unread, Chunky)));
        assert_eq!(remedy.first, Some(STORED_PLAINLY), "{size:?} in {unread:?}");
        assert_eq!(after_the_words(&remedy), commands);
    }
    for (planes, first) in [(Chunky, None), (Planar, Some(STORED_PLAINLY))] {
        let file = cmyk((100, 90), (128, 128), planes);
        assert_eq!(remedy_of(refused(&file)).first, first, "{planes:?}");
    }
}

#[test]
fn a_master_libvips_cannot_decode_ends_its_command_in_failure() {
    let Commands {
        input,
        in_order,
        output,
    } = Commands::direct(TIFF_INPUT);
    let converted = |file: &[u8]| run((input, file), &in_order, output);
    let tile = file_of(&[TiledImage {
        color: PhotometricInterpretation::RGB,
        samples: 3,
        tiles: vec![[200, 100, 50].repeat(256)],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }]);
    let strip = Strip::of(PhotometricInterpretation::RGB, 8, &[200, 100, 50], &[]).file();
    for (sound, tag) in [(tile, Tag::TileOffsets), (strip, Tag::StripOffsets)] {
        assert!(converted(&sound).is_ok(), "{tag:?}");
        // The pixels are right after the header of the file, and then said to
        // be past its end.
        let cut = retagged(sound, tag, &[8, 0, 0, 0], &[0, 0, 0, 1]);
        assert!(converted(&cut).is_err(), "{tag:?}");
    }
}

#[test]
fn a_conversion_compresses_and_keeps_the_pixels() {
    // No two rows or columns are alike.
    let sample = |x: u16, y: u16| x.to_le_bytes()[0] ^ y.to_le_bytes()[0];
    let samples = (0..90).flat_map(|y| (0..100).map(move |x| sample(x, y)));
    let own = raster((100, 90), samples.collect());
    // An image after it that is no version of it, or is one of another
    // colour.
    let inked = TiledImage {
        color: PhotometricInterpretation::CMYK,
        samples: 4,
        ..TiledImage::reduced((50, 45), 0)
    };
    for second in [TiledImage::gray((16, 16), |_, _| 7), inked] {
        let file = file_of(&[TiledImage::gray((100, 90), sample), second]);
        let copy = copy_of("two images", &file, &own);
        let compression = Decoder::new(Cursor::new(copy.file))
            .and_then(|mut decoder| decoder.get_tag_unsigned::<u16>(Tag::Compression));
        assert_eq!(
            compression.expect("the copy is a TIFF"),
            CompressionMethod::Deflate.to_u16()
        );
    }
}

#[test]
fn a_large_tiled_tiff_with_one_level_is_advised() {
    let what = "large TIFF with one level: zoomed-out requests decode every tile they cover";
    // No two rows or columns next to each other are alike.
    let sample = |x: u16, y: u16| x.to_le_bytes()[0] ^ y.to_le_bytes()[0];
    let opened = |image: TiledImage| {
        let file = file_of(&[image]);
        let master = open_master(Cursor::new(file.clone())).expect("the master is served");
        (file, master)
    };
    let (file, mut large) = opened(TiledImage::gray((2001, 2000), sample));
    let advice = advice_of(large.as_ref());
    assert_eq!(advice.what, what);
    let pixels = whole(large.as_mut());
    let copy = remedied("a large TIFF", &file, &advice.remedy, &Held::Whole(&pixels));
    let levels = copy.master.describe().sizes.len();
    assert!(levels > 1, "the copy has {levels} level");

    // Four million pixels exactly are not large.
    let (_, small) = opened(TiledImage::gray((2000, 2000), sample));
    assert_eq!(small.advisories(), []);

    // libvips reads no planes in tiles, so the operator joins them first.
    let plane = TiledImage::gray((2001, 2000), sample);
    let (_, planar) = opened(TiledImage {
        color: PhotometricInterpretation::RGB,
        samples: 3,
        planes: PlanarConfiguration::Planar,
        tiles: [plane.tiles.as_slice(); 3].concat(),
        ..plane
    });
    let in_words = advice_of(planar.as_ref());
    assert_eq!(in_words.what, what);
    assert_eq!(in_words.remedy.first, Some(STORED_PLAINLY));
    // Joined, its planes are samples of 8 bits like the gray ones.
    assert_eq!(after_the_words(&in_words.remedy), advice.remedy);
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
