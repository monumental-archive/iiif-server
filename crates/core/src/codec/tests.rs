// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The ladder every codec states its levels in, and what the codecs do
//! with a master no fixture is.

use core::array;
use std::{
    fs,
    io::Cursor,
    process::Command,
    sync::{Barrier, mpsc},
    thread,
};

use rstest::rstest;
use tempfile::TempDir;
use tiff::{
    TiffResult,
    encoder::{
        TiffEncoder,
        compression::{CompressionAlgorithm as _, Deflate, Lzw, Packbits},
    },
    tags::{
        PhotometricInterpretation::{
            BlackIsZero, CIELab, CMYK, IccLab, ItuLab, RGB, RGBPalette, WhiteIsZero, YCbCr,
        },
        PlanarConfiguration::{Chunky, Planar},
    },
};

use super::*;
use Lossless::{Plain, Predicted};
use moxcms::ColorProfile;
use png::chunk::ChunkType;

use crate::{
    colour::{description, tests::encoded},
    encode::JpegQuality,
    eval::evaluate,
    grammar::ImageRequest,
    info::Limits as Ceilings,
    pipeline::execute,
};

#[path = "../../tests/support/tiled_tiff.rs"]
mod tiled_tiff;

use tiled_tiff::{TiledImage, tiled_tiff};

/// The committed pyramidal TIFF: 1024×768 in 256 px tiles.
const PYRAMID: &[u8] = include_bytes!("../../../../tests/fixtures/rgb_pyramid.tif");

/// The file `output` once the `steps` have run, in order, in a directory that
/// holds `file` under the name `input`.
///
/// # Errors
///
/// A step fails: which one, how it ends and what it says. Or there is no
/// scratch directory, no such program or no such output.
pub(crate) fn run(input: (&str, &[u8]), steps: &[Step], output: &str) -> Result<Vec<u8>, String> {
    run_on(&[input], steps, [output]).map(|[file]| file)
}

/// The same in a directory that holds each of `files` under its name, and each
/// of the `outputs`.
///
/// # Errors
///
/// As [`run`].
pub(super) fn run_on<const COUNT: usize>(
    files: &[(&str, &[u8])],
    steps: &[Step],
    outputs: [&str; COUNT],
) -> Result<[Vec<u8>; COUNT], String> {
    let scratch = TempDir::new().map_err(|err| err.to_string())?;
    for (name, file) in files {
        fs::write(scratch.path().join(name), file).map_err(|err| err.to_string())?;
    }
    for step in steps {
        let mut command = match step {
            Step::Program(program, arguments) => {
                let mut command = Command::new(program);
                command.args(arguments);
                command
            }
            Step::Line { line, does: _ } => {
                let mut command = Command::new("sh");
                command.args(["-c", line]);
                command
            }
        };
        let ran = command
            .current_dir(scratch.path())
            .output()
            .map_err(|err| format!("{step}: {err}"))?;
        if !ran.status.success() {
            let said = String::from_utf8_lossy(&ran.stderr);
            return Err(format!("{step}: {}, {said}", ran.status));
        }
    }
    let mut read = outputs.map(|_| Vec::new());
    for (file, output) in read.iter_mut().zip(outputs) {
        *file = fs::read(scratch.path().join(output)).map_err(|err| format!("{output}: {err}"))?;
    }
    Ok(read)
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

/// The copy that the commands of `remedy` make of a `master`. It leaves nothing
/// to the operator, and the copy opens. `what` names the master where one of
/// these is not so.
fn copied(what: &str, master: &[u8], remedy: &Remedy) -> Remedied {
    assert_eq!(remedy.first, None, "{what}: the commands are enough");
    let Commands {
        input,
        in_order,
        output,
        windows: _,
    } = remedy.commands.as_ref().expect("the remedy has commands");
    let file = run((input, master), in_order, output)
        .map_err(|err| format!("{what}: {err}"))
        .expect("each command succeeds");
    opened_copy(what, file)
}

/// The copy in `file`, which opens, of the master that `what` names.
fn opened_copy(what: &str, file: Vec<u8>) -> Remedied {
    let master = open_master(
        Cursor::new(file.clone()),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .map_err(|err| format!("{what}: {err}"))
    .expect("the copy opens");
    Remedied { file, master }
}

/// The copy that `remedy` makes of a `master`, which is as [`copied`] has it,
/// needs no remedy of its own, and has the pixels `held`.
pub(super) fn remedied(what: &str, master: &[u8], remedy: &Remedy, held: &Held<'_>) -> Remedied {
    let copy = copied(what, master, remedy);
    assert_holds(what, copy, held)
}

/// The copy in `file` of the master that `what` names, as [`remedied`] has it.
pub(super) fn held_copy(what: &str, file: Vec<u8>, held: &Held<'_>) -> Remedied {
    assert_holds(what, opened_copy(what, file), held)
}

/// Check that a `copy` needs no remedy of its own, and has the pixels `held`. It
/// is given back.
fn assert_holds(what: &str, mut copy: Remedied, held: &Held<'_>) -> Remedied {
    assert_eq!(copy.master.advisories(), [], "{what}");
    match held {
        Held::Whole(pixels) => assert_same(what, &whole(copy.master.as_mut()), pixels),
        Held::Regions(size, regions) => {
            assert_eq!(copy.master.dimensions(), *size, "{what}");
            for (region, pixels) in *regions {
                let decoded = copy
                    .master
                    .decode_crop(*region, (region.width, region.height))
                    .expect("the region decodes");
                assert_same(&format!("{what}, {region:?}"), &decoded, pixels);
            }
        }
    }
    copy
}

/// Check that `copy` is the picture `pixels`: its size, its layout, and every
/// sample.
fn assert_same(what: &str, copy: &Raster, pixels: &Raster) {
    let shape = |raster: &Raster| (raster.width(), raster.height(), raster.layout());
    assert_eq!(shape(copy), shape(pixels), "{what}");
    let mut samples = copy.data().iter().zip(pixels.data()).enumerate();
    let other = samples.find(|(_, (made, right))| made != right);
    assert_eq!(
        other, None,
        "{what}: the place of a sample, the copy's, and the right one"
    );
}

/// Check that no sample of `made` is more than `most` from the one of `right`,
/// a picture of the same size and layout.
pub(super) fn assert_near(what: &str, made: &Raster, right: &Raster, most: u8) {
    let shape = |raster: &Raster| (raster.width(), raster.height(), raster.layout());
    assert_eq!(shape(made), shape(right), "{what}");
    let apart = made.data().iter().zip(right.data());
    let furthest = apart.map(|(one, other)| one.abs_diff(*other)).max();
    assert!(
        furthest <= Some(most),
        "{what}: {furthest:?} of 255 from the right picture, where {most} is the most"
    );
}

/// The picture that libvips makes in sRGB of the master `file`, by the profile
/// in it, of samples of a `model`: converted at 16 bits where it `is_deep`, and
/// cut to its high bytes, or at 8. A gray master's is gray. libvips reads it by
/// its name, `input`.
///
/// Gray and RGB of 16 bits are converted in two steps, by way of floats: in one,
/// libvips takes them from a table of a few colours, and is up to 14 of 255 off.
/// At 8 bits one step is the nearer to exact arithmetic. Inks are converted in
/// one at either depth: a profile of them is a table, and the engine too takes
/// them to sRGB by one table made of it.
///
/// With it comes the furthest a right picture may be from it: how far libvips is
/// from exact arithmetic by that route, 1 at 8 bits and 2 at 16, and the 1 that
/// this server is. Of inks there is no exact picture, and it is 6.
pub(super) fn converted_by_vips(
    (input, file): (&str, &[u8]),
    model: Model,
    is_deep: bool,
) -> (Raster, u8) {
    let most = match (model, is_deep) {
        (Model::Cmyk, _) => 6,
        (_, false) => 2,
        (_, true) => 3,
    };
    let depth = if is_deep { "16" } else { "8" };
    let channels = if model == Model::Gray { "1" } else { "3" };
    let mut steps = if model == Model::Cmyk || !is_deep {
        vec![Step::program(
            "vips",
            &[
                "icc_transform",
                input,
                "srgb.v",
                "srgb",
                "--embedded",
                "--depth",
                depth,
            ],
        )]
    } else {
        vec![
            Step::program("vips", &["icc_import", input, "lab.v", "--embedded"]),
            Step::program(
                "vips",
                &[
                    "icc_export",
                    "lab.v",
                    "srgb.v",
                    "--output-profile",
                    "srgb",
                    "--depth",
                    depth,
                ],
            ),
        ]
    };
    // A PNM file cannot say what its colours are. A PNG that libvips writes has
    // the code points of the master, whatever it is told to leave out.
    steps.push(Step::program(
        "vips",
        &["extract_band", "srgb.v", "srgb.pnm", "0", "--n", channels],
    ));
    let made = run((input, file), &steps, "srgb.pnm").expect("libvips converts it");
    (of_a_pnm(&made), most)
}

/// The picture in a PNM `file` that libvips writes, its samples of 16 bits cut
/// to their high bytes, which come first. Its header ends with a line of the
/// sides, and one of the number that is white.
fn of_a_pnm(file: &[u8]) -> Raster {
    let (end, white, sample_bytes) = [(&b"\n255\n"[..], 1), (b"\n65535\n", 2)]
        .into_iter()
        .find_map(|(white, sample_bytes)| {
            let end = file.windows(white.len()).position(|line| line == white)?;
            Some((end, white, sample_bytes))
        })
        .expect("a sample is of 8 bits or of 16");
    let (header, rest) = file.split_at(end);
    let sides: Vec<u16> = header
        .rsplit(|byte| *byte == b'\n')
        .next()
        .and_then(|line| str::from_utf8(line).ok())
        .expect("the header has the sides")
        .split(' ')
        .map(|side| side.parse().expect("a side is a number"))
        .collect();
    let (&size, _) = sides.split_first_chunk::<2>().expect("there are two");
    let samples = rest.strip_prefix(white).expect("the samples follow");
    raster(
        size.into(),
        samples.iter().step_by(sample_bytes).copied().collect(),
    )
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
        CodecError::NoSuchPage | CodecError::Raster(_) => None,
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

/// The 8-bit sample of a `channel` at `x`, `y`. Each row holds every one there
/// is, and 256 rows hold every pair of them that two channels next to each
/// other may be. No two rows or columns next to each other are alike.
pub(super) fn sample_at(x: u32, y: u32, channel: u8) -> u8 {
    let number = u32::from(channel);
    let across = number.wrapping_mul(2).wrapping_add(1);
    let down = number.wrapping_mul(3).wrapping_add(2);
    let [sample, ..] = x
        .wrapping_mul(across)
        .wrapping_add(y.wrapping_mul(down))
        .to_le_bytes();
    sample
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
        // A side of one pixel stays one, and the other gets smaller.
        ((3000, 1), &[(1500, 1)], whole(2)),
        ((3000, 1), &[(1500, 1), (750, 1)], whole(4)),
        ((1, 3000), &[(1, 1500)], whole(2)),
        ((1, 3000), &[(1, 1500), (1, 750)], whole(4)),
        ((3000, 2), &[(1500, 1), (750, 1)], whole(4)),
        ((3000, 1), &[(3000, 1)], None),
        ((3000, 1), &[(1500, 2)], None),
        ((1, 3000), &[(2, 1500)], None),
        ((1, 1), &[(1, 1)], None),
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
    let ceiling = u32::try_from(DEFAULT_MAX_DECODE_PIXELS.get()).expect("it fits one side");
    let remedy = Remedy::commands(Commands::direct("in.png"));
    let guarded = |height| {
        guard_resident_pixels((1, height), DEFAULT_MAX_DECODE_PIXELS, &remedy)
            .map_err(|err| err.to_string())
    };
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

/// With commands alone, and after either of the words that come before them.
#[test]
fn a_command_on_a_tiff_in_zstd_names_the_build_it_needs_on_windows() {
    for (samples, tile, words) in [
        (3, (256, 256), None),
        (3, (100, 100), Some(STORED_PLAINLY)),
        (4, (256, 256), Some(MADE_PLAIN)),
    ] {
        let of = |compression| of_a_large_tiff(samples, tile, compression);
        let [zstd, lzw] = [CompressionMethod::ZSTD, CompressionMethod::LZW].map(of);
        assert_eq!(zstd.first, words);
        assert_eq!(zstd.told(false), lzw.told(false));
        assert_eq!(lzw.told(true), lzw.told(false));
        assert_eq!(
            zstd.told(true),
            format!(
                "{} \u{2014} this command needs libvips' `all` build",
                zstd.told(false)
            )
        );
    }
}

/// The remedy of the JPEG `file` once its frame header, whose `marker` is this,
/// says that it is large.
fn of_a_large_jpeg(file: &[u8], marker: u8) -> Remedy {
    let mut large = file.to_vec();
    let frame = large.windows(2).position(|pair| *pair == [0xFF, marker]);
    // The height and the width follow the marker, the length and the depth.
    large
        .get_mut(frame.expect("a frame header")..)
        .and_then(|header| header.get_mut(5..9))
        .expect("a height and a width")
        .copy_from_slice(&[0x07, 0xD1, 0x07, 0xD1]);
    let master = open_master(
        Cursor::new(large),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("its header is read");
    advice_of(master.as_ref()).remedy
}

/// The remedy of a large TIFF of so many `samples` to a pixel, in tiles of the
/// sides `tile` and in this `compression`.
fn of_a_large_tiff(samples: u16, tile: (u32, u32), compression: CompressionMethod) -> Remedy {
    let stored = Stored {
        color: RGB,
        samples,
        extra: Vec::new(),
        bits: 8,
        format: SampleFormat::Uint,
        planes: Chunky,
        compression,
        predictor: Predictor::None,
        fill_order: 1,
        has_profile: false,
    };
    stored.remedy((2001, 2001), Some(tile))
}

/// A JPEG in arithmetic coding of two components, which ends where its image
/// data would start.
const OF_TWO: &[u8] = b"\xFF\xD8\xFF\xC9\0\x0E\x08\0\x10\0\x10\x02\x01\x11\0\x02\x11\0\
    \xFF\xDA\0\x0A\x02\x01\0\x02\0\0\x3F\0";

/// Of a plain JPEG it is known, and of a TIFF's tiles no tag says it. The last
/// row of a plain one, and the last two of a TIFF, have words before their
/// command on every system.
#[rstest]
#[case(
    of_a_large_jpeg(include_bytes!("../../../../tests/fixtures/rgb_arithmetic.jpg"), 0xC9),
    "",
    "save it again as a JPEG without arithmetic coding first, then "
)]
#[case(
    of_a_large_jpeg(
        include_bytes!("../../../../tests/fixtures/rgb_arithmetic_progressive.jpg"),
        0xCA
    ),
    "",
    "save it again as a JPEG without arithmetic coding first, then "
)]
#[case(
    of_a_large_jpeg(include_bytes!("../../../../tests/fixtures/gray_arithmetic.jpg"), 0xC9),
    "",
    "save it again as a JPEG without arithmetic coding first, then "
)]
#[case(
    of_a_large_jpeg(
        include_bytes!("../../../../tests/fixtures/gray_arithmetic_progressive.jpg"),
        0xCA
    ),
    "",
    "save it again as a JPEG without arithmetic coding first, then "
)]
#[case(
    remedy_of(refused(OF_TWO)),
    "make it 8-bit gray or sRGB first, then ",
    "make it 8-bit gray or sRGB first, and save it again as a JPEG without arithmetic coding, then "
)]
#[case(
    of_a_large_tiff(3, (256, 256), CompressionMethod::ModernJPEG),
    "",
    "if its tiles are in arithmetic coding, save it again without that first, then "
)]
#[case(
    of_a_large_tiff(3, (100, 100), CompressionMethod::ModernJPEG),
    "store it with its planes together, in 256 px tiles, first, then ",
    "store it with its planes together, in 256 px tiles, first, and if its tiles are in \
    arithmetic coding, save it again without that, then "
)]
#[case(
    of_a_large_tiff(4, (256, 256), CompressionMethod::ModernJPEG),
    "make it 8-bit gray or sRGB first, then ",
    "make it 8-bit gray or sRGB first, and if its tiles are in arithmetic coding, save it again \
    without that, then "
)]
fn a_command_for_arithmetic_coding_says_where_it_runs(
    #[case] remedy: Remedy,
    #[case] elsewhere: &str,
    #[case] on_windows: &str,
) {
    let input = remedy.commands.as_ref().expect("there is one").input;
    // The message names no other system: this is all of it.
    let told = |words: &str| {
        format!(
            "{words}convert with: vips tiffsave \"{input}[fail_on=warning]\" out.tif --tile \
            --pyramid --compression deflate"
        )
    };
    assert_eq!(remedy.told(false), told(elsewhere));
    assert_eq!(remedy.told(true), told(on_windows));
}

#[test]
fn a_command_for_any_other_coding_runs_on_windows() {
    let file = include_bytes!("../../../../tests/fixtures/gray_plain.jpg");
    for remedy in [
        of_a_large_jpeg(file, 0xC0),
        of_a_large_tiff(3, (256, 256), CompressionMethod::Deflate),
    ] {
        assert_eq!(remedy.told(true), remedy.told(false));
    }
}

#[test]
fn a_step_prints_an_argument_in_quotes_where_it_needs_them() {
    for (step, printed) in [
        (
            Step::program("a", &["--b=c_d", "-e", "f/g.h", "i:0", "J"]),
            "a --b=c_d -e f/g.h i:0 J",
        ),
        (Step::program("a", &["-b", "{1,2}"]), "a -b \"{1,2}\""),
        (Step::program("a", &["b[c=d]", "e"]), "a \"b[c=d]\" e"),
        (
            Step::Line {
                line: "{ cat a; } > b".to_owned(),
                does: "copy a to b",
            },
            "{ cat a; } > b",
        ),
    ] {
        assert_eq!(step.to_string(), printed);
    }
}

#[test]
fn several_steps_are_told_apart_on_windows() {
    let commands = |first| Commands::new("in.a", vec![first], Step::program("d", &["c"]), "out.g");
    let programs = Remedy::commands(commands(Step::program("b", &["in.a", "c"])));
    assert_eq!(programs.told(false), "convert with: b in.a c && d c");
    assert_eq!(programs.told(true), "convert with: b in.a c, then: d c");
    let of_a_bmp = Preparation::of("in.bmp").keeping(3, 4).pyramid();
    assert_eq!(
        Remedy::commands(of_a_bmp).told(true),
        "convert with: vips extract_band \"in.bmp[fail_on=warning]\" extract_band.v 0 --n 3, \
        then: vips tiffsave extract_band.v out.tif --tile --pyramid --compression deflate \
        \u{2014} these commands need libvips' `all` build"
    );
    // A line for a POSIX shell is in words there, wherever it stands.
    let line = || Step::Line {
        line: "cat in.a > c".to_owned(),
        does: "copy it to c",
    };
    let line_first = Remedy::commands(commands(line()));
    assert_eq!(line_first.told(false), "convert with: cat in.a > c && d c");
    assert_eq!(line_first.told(true), "copy it to c, then: d c");
    let steps = vec![Step::program("b", &["in.a"])];
    let line_last = Remedy::commands(Commands::new("in.a", steps, line(), "c"));
    assert_eq!(
        line_last.told(false),
        "convert with: b in.a && cat in.a > c"
    );
    assert_eq!(
        line_last.told(true),
        "convert with: b in.a, then: copy it to c"
    );
}

#[test]
fn a_remedy_prints_its_words_its_commands_or_both() {
    let commands = || {
        let steps = vec![
            Step::program("b", &["in.a", "c"]),
            Step::program("d", &["c", "e"]),
        ];
        Commands::new("in.a", steps, Step::program("f", &["e", "out.g"]), "out.g")
    };
    for (remedy, printed) in [
        (Remedy::words("look at it"), "look at it"),
        (
            Remedy::commands(commands()),
            if cfg!(windows) {
                "convert with: b in.a c, then: d c e, then: f e out.g"
            } else {
                "convert with: b in.a c && d c e && f e out.g"
            },
        ),
        (
            Remedy::words_then_commands("look at it", commands()),
            if cfg!(windows) {
                "look at it, then convert with: b in.a c, then: d c e, then: f e out.g"
            } else {
                "look at it, then convert with: b in.a c && d c e && f e out.g"
            },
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
    let tiff =
        TiffPyramid::open(Cursor::new(PYRAMID), &Engine::default()).expect("the pyramid opens");
    let ladder = ladder((1024, 768), &[(512, 384), (256, 192)]).expect("each is a level");
    let tilings = [(); 3].map(|()| Tiling {
        kind: super::ChunkType::Tile,
        chunk: (nonzero(256), nonzero(256)),
        packing: Packing::Pixels,
        stated: RGB,
        colour: Engine::default().conversion(None, Model::Rgb, Depth::Eight),
        alpha: None,
        row_bytes: 768,
        framed: Arc::default(),
    });
    assert_eq!(
        format!("{tiff:?}"),
        format!(
            "TiffPyramid {{ first_ifd: 0, ladder: {ladder:?}, layout: Rgb8, tilings: {tilings:?}, \
            current_ifd: 2, .. }}"
        )
    );
}

#[test]
fn a_level_the_file_does_not_hold_is_corrupt() {
    let mut tiff =
        TiffPyramid::open(Cursor::new(PYRAMID), &Engine::default()).expect("the pyramid opens");
    assert_eq!(
        tiff.decode_region(3, 0, 0, NonZeroU32::MIN, NonZeroU32::MIN)
            .map_err(|err| err.to_string()),
        Err("corrupt master: no level 3".to_owned())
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
fn an_empty_chunk_is_corrupt() {
    assert_eq!(
        chunk_sides((256, 128)).map_err(|err| err.to_string()),
        Ok((nonzero(256), nonzero(128)))
    );
    for sides in [(0, 256), (256, 0)] {
        assert_eq!(
            chunk_sides(sides).map_err(|err| err.to_string()),
            Err("corrupt master: level has empty tiles or strips".to_owned())
        );
    }
}

#[test]
fn a_file_shorter_than_any_signature_is_unrecognized() {
    for bytes in [b"".as_slice(), b"\0\0\0\x0CjP  \r\n\x87"] {
        assert_eq!(
            open_master(
                Cursor::new(bytes),
                DEFAULT_MAX_DECODE_PIXELS,
                &Engine::default()
            )
            .map(|master| master.dimensions())
            .map_err(|err| err.to_string()),
            Err(
                "unsupported master: unrecognized master format (supported: \
                TIFF, JP2, JPH, JPEG 2000 codestream, HTJ2K codestream, JPEG, PNG, GIF, WebP, \
                BMP, PNM, JPEG XL) \u{2014} make it 8-bit gray or sRGB first, then convert with: \
                vips tiffsave \"in[fail_on=warning]\" out.tif --tile --pyramid --compression \
                deflate"
                    .to_owned()
            )
        );
    }
}

#[rstest]
#[case::tiff(b"II*\0\x08\0\0\0, and more", Some(MasterKind::Tiff))]
#[case::tiff_from_the_high_byte(b"MM\0*\0\0\0\x08, and more", Some(MasterKind::Tiff))]
#[case::bigtiff(b"II+\0\x08\0\0\0, and more", Some(MasterKind::Tiff))]
#[case::bigtiff_from_the_high_byte(b"MM\0+\0\x08\0\0, and more", Some(MasterKind::Tiff))]
#[case::jp2(b"\0\0\0\x0CjP  \r\n\x87\n, and more", Some(MasterKind::Jp2))]
#[case::jpeg_2000_codestream(b"\xFF\x4F\xFF\x51, and more", Some(MasterKind::Jpeg2000Codestream))]
#[case::jpeg(b"\xFF\xD8\xFF\xE0, and more", Some(MasterKind::Jpeg))]
#[case::png(b"\x89PNG\r\n\x1A\n, and more", Some(MasterKind::Png))]
#[case::gif_87(b"GIF87a, and more", Some(MasterKind::Gif))]
#[case::gif_89(b"GIF89a, and more", Some(MasterKind::Gif))]
#[case::bmp(b"BM, and more of it", Some(MasterKind::Bmp))]
#[case::pgm(b"P5 8 8 255, and more", Some(MasterKind::Pnm))]
#[case::ppm(b"P6 8 8 255, and more", Some(MasterKind::Pnm))]
#[case::webp(b"RIFF\0\0\0\0WEBP, and more", Some(MasterKind::Webp))]
#[case::jpeg_xl_codestream(b"\xFF\x0A, and more of it", Some(MasterKind::JpegXl))]
#[case::jpeg_xl_in_boxes(b"\0\0\0\x0CJXL \r\n\x87\n, and more", Some(MasterKind::JpegXl))]
#[case::riff_of_another_kind(b"RIFF\0\0\0\0WAVE, and more", None)]
#[case::webp_outside_a_riff(b"RIFX\0\0\0\0WEBP, and more", None)]
#[case::cut_tiff(b"II*", None)]
#[case::cut_jp2(b"\0\0\0\x0CjP  \r\n\x87", None)]
#[case::cut_codestream(b"\xFF\x4F\xFF", None)]
#[case::cut_jpeg(b"\xFF", None)]
#[case::cut_png(b"\x89PN", None)]
#[case::cut_gif(b"GIF89", None)]
#[case::cut_bmp(b"B", None)]
#[case::cut_pnm(b"P", None)]
#[case::cut_webp(b"RIFF\0\0\0\0WEB", None)]
#[case::cut_jpeg_xl(b"\0\0\0\x0CJXL \r\n\x87", None)]
#[case::empty(b"", None)]
fn a_master_is_taken_for_the_kind_its_first_bytes_are(
    #[case] file: &[u8],
    #[case] expected: Option<MasterKind>,
) {
    let mut reader = Cursor::new(file);
    assert_eq!(
        kind_by_signature(&mut reader).map_err(|err| err.to_string()),
        Ok(expected)
    );
    assert_eq!(reader.position(), 0, "the reader is back at its start");
}

#[test]
fn the_refusal_of_an_unrecognized_file_names_every_kind() {
    let refusal = opened(b"not an image".to_vec()).expect_err("it is no master");
    for kind in MasterKind::VARIANTS {
        assert!(refusal.contains(&kind.to_string()), "{kind}: {refusal}");
    }
}

/// How opening `file` is refused, or the sides it opens at.
fn opened(file: Vec<u8>) -> Result<(NonZeroU32, NonZeroU32), String> {
    open_master(
        Cursor::new(file),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .map(|master| master.dimensions())
    .map_err(|err| err.to_string())
}

#[test]
fn a_jp2_with_a_mapping_and_no_palette_is_refused() {
    let file = include_bytes!("../../../../tests/fixtures/jp2_mapping_alone.jp2");
    let refused = "corrupt master: JP2 parse: a component mapping box (cmap) with no palette \
        box (pclr)";
    assert_eq!(opened(file.to_vec()), Err(refused.to_owned()));
}

#[test]
fn a_jp2_with_a_palette_and_no_mapping_is_refused() {
    let mut file = include_bytes!("../../../../tests/fixtures/jp2_palette.jp2").to_vec();
    let kind = file
        .windows(4)
        .position(|run| run == b"cmap")
        .expect("the file has a mapping");
    // A type of box no reader knows, which each is to skip.
    file.splice(kind..kind.saturating_add(4), *b"free");
    let refused = "corrupt master: JP2 parse: a palette box (pclr) with no component mapping \
        box (cmap)";
    assert_eq!(opened(file), Err(refused.to_owned()));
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

/// The columns of a palette, by the number of a colour: its red is the number,
/// its green all the bits the number lacks, and its blue the bits of the number
/// in reverse.
const COLUMNS: [fn(u8) -> u8; 3] = [|red| red, |lacking| !lacking, u8::reverse_bits];

/// The kinds of a sample after the colour (`ExtraSamples`; TIFF 6.0, page
/// 31): one of no meaning, an alpha the colour is multiplied by, and one that
/// it is not.
const FURTHER: u16 = 0;
/// See [`FURTHER`].
const MULTIPLIED: u16 = 1;
/// See [`FURTHER`].
const ALPHA: u16 = 2;

/// Width and height of the images whose copies are made: in them [`sample_at`]
/// gives every sample there is, and every pair.
const SIZE: (u16, u16) = (256, 256);

/// Where each pixel of an image of this `size` is, row by row.
fn places((width, height): (u16, u16)) -> impl Iterator<Item = (u32, u32)> {
    (0..height.into()).flat_map(move |y| (0..width.into()).map(move |x| (x, y)))
}

/// The higher byte of a sample of 16 bits.
fn high(sample: u16) -> u8 {
    let [byte, _] = sample.to_be_bytes();
    byte
}

/// How many samples of a pixel are its colour.
fn colours_of(color: PhotometricInterpretation) -> u8 {
    if matches!(color, BlackIsZero | WhiteIsZero) {
        1
    } else if color == CMYK {
        4
    } else {
        3
    }
}

/// The alpha at `x`, `y`, of 16 bits: each colour a row holds meets another one
/// in every row.
fn alpha_at(x: u32, y: u32) -> u16 {
    let ([low, ..], [high, ..]) = (x.to_le_bytes(), y.to_le_bytes());
    u16::from_be_bytes([high, low])
}

/// The samples of the pixel at `x`, `y`, of 16 bits, where these `extra` ones
/// come after its colour. Each has a range of its own, but that a colour
/// multiplied by its alpha is no more than that.
fn pixel(color: PhotometricInterpretation, extra: &[u16], (x, y): (u32, u32)) -> Vec<u16> {
    let varied = |channel| u16::from_be_bytes([sample_at(x, y, channel), sample_at(y, x, channel)]);
    let alpha = alpha_at(x, y);
    let colours = (0..colours_of(color)).map(varied).map(|sample| {
        if extra.first() == Some(&MULTIPLIED) {
            let part = u32::from(sample).wrapping_mul(u32::from(alpha).wrapping_add(1));
            let [_, _, low, high] = part.to_le_bytes();
            u16::from_le_bytes([low, high])
        } else {
            sample
        }
    });
    let after = (colours_of(color)..).zip(extra).map(|(channel, kind)| {
        if *kind == FURTHER {
            varied(channel)
        } else {
            alpha
        }
    });
    colours.chain(after).collect()
}

/// The bytes of `samples` of 8 or of 16 `bits`: of one of 8, its high byte.
fn stored(bits: u16, samples: Vec<u16>) -> impl Iterator<Item = u8> {
    samples.into_iter().flat_map(move |sample| {
        let [low, high] = sample.to_le_bytes();
        (bits == 16).then_some(low).into_iter().chain([high])
    })
}

impl Strip {
    /// An uncompressed image of [`SIZE`] whose pixels are each a [`pixel`], in
    /// unsigned samples of 8 or of 16 `bits`.
    fn varied(color: PhotometricInterpretation, bits: u16, extra: &[u16]) -> Self {
        let samples = pixel(color, extra, (0, 0));
        Self {
            size: SIZE,
            data: places(SIZE)
                .flat_map(|place| stored(bits, pixel(color, extra, place)))
                .collect(),
            ..Self::of(color, bits, &samples, extra)
        }
    }

    /// The bytes in one of its rows, uncompressed.
    fn row_bytes(&self) -> usize {
        let rows = usize::from(self.size.1);
        self.data.len().checked_div(rows).expect("there are rows")
    }

    /// An uncompressed image of 48×32 pixels that are all the same, in
    /// unsigned samples of 8 or of 16 `bits`: for a test of what is said of a
    /// master, not of what is made of it.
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
        self.after(&[])
    }

    /// The TIFF file of an image that these `tags` are all there is of, where
    /// there are any, and then this one.
    fn after(&self, tags: &[(u16, &[u16])]) -> Vec<u8> {
        let mut file = Cursor::new(Vec::new());
        let mut write = || {
            let mut encoder = TiffEncoder::new(&mut file)?;
            if !tags.is_empty() {
                let mut directory = encoder.image_directory()?;
                for (tag, values) in tags {
                    directory.write_tag(Tag::from_u16_exhaustive(*tag), *values)?;
                }
                directory.finish()?;
            }
            self.write(&mut encoder)
        };
        write().expect("the TIFF encodes");
        file.into_inner()
    }

    /// # Errors
    ///
    /// The encoder refuses a value it is given.
    fn write(&self, encoder: &mut TiffEncoder<&mut Cursor<Vec<u8>>>) -> TiffResult<()> {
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
        let row = self.row_bytes();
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

    /// The palette of an image that has one, see [`COLUMNS`].
    fn palette(&self) -> Vec<u16> {
        if self.color != RGBPalette {
            return Vec::new();
        }
        let colours = 2_usize.saturating_pow(self.bits.into());
        COLUMNS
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
    open_master(
        Cursor::new(file.to_vec()),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .map(|master| master.dimensions())
    .expect_err("the master is refused")
}

/// What a TIFF is told to run: its refusal's remedy, or, where it is served,
/// that of the advice it gets where it is large.
fn told_of(file: &[u8]) -> Remedy {
    TiffPyramid::open(Cursor::new(file), &Engine::default())
        .map_or_else(remedy_of, |tiff| tiff.remedy)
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

/// The copy that the commands a TIFF is told make, whose pixels are these. They
/// are the TIFF's own too, where it is served.
fn copy_of(what: &str, file: &[u8], pixels: &Raster) -> Remedied {
    if let Ok(mut master) = open_master(
        Cursor::new(file.to_vec()),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    ) {
        assert_same(
            &format!("{what}, as served"),
            &whole(master.as_mut()),
            pixels,
        );
    }
    remedied(what, file, &told_of(file), &Held::Whole(pixels))
}

/// The pixels of the copy that the commands a TIFF is told make.
fn converted(what: &str, strip: &Strip) -> Raster {
    let file = strip.file();
    whole(copied(what, &file, &told_of(&file)).master.as_mut())
}

/// The pixels of a master this server serves.
fn served(file: Vec<u8>) -> Raster {
    let mut master = open_master(
        Cursor::new(file),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the master is served");
    whole(master.as_mut())
}

/// A kind of TIFF, as an image of it, and the pixels of the copy that the
/// commands it is told make.
type Kind = (Strip, Raster);

/// A `sample` laid over white at its `alpha`, 255 - (255 - s) × a / 255, rounded
/// to the nearest.
fn over_white(sample: u8, alpha: u8) -> u8 {
    let lacking = u32::from(!sample);
    let twice = lacking.wrapping_mul(alpha.into()) << 1_i32;
    let taken = u8::try_from(twice.wrapping_add(255) / 510);
    !taken.expect("it is no more than white")
}

/// The image of a gray or an RGB [`Strip::varied`] as it is seen: the high byte
/// of each sample, over white where it has alpha.
fn laid_over_white(color: PhotometricInterpretation, extra: &[u16]) -> Raster {
    let data = places(SIZE).flat_map(|place| {
        let alpha = high(alpha_at(place.0, place.1));
        let colours = pixel(color, extra, place).into_iter().map(high);
        colours
            .take(colours_of(color).into())
            .map(|sample| {
                let shown = if color == WhiteIsZero {
                    !sample
                } else {
                    sample
                };
                match extra.first() {
                    Some(&ALPHA) => over_white(shown, alpha),
                    Some(&MULTIPLIED) => shown.wrapping_add(!alpha),
                    _ => shown,
                }
            })
            .collect::<Vec<_>>()
    });
    raster(SIZE, data.collect())
}

/// Gray or RGB of 8 `bits` or 16, whose samples no step changes but to lay
/// them over white.
fn gray_or_rgb(color: PhotometricInterpretation, bits: u16, extra: &[u16]) -> Kind {
    let seen = laid_over_white(color, extra);
    (Strip::varied(color, bits, extra), seen)
}

/// An image of fewer `bits` or of a palette, its bytes those of [`sample_at`],
/// and its pixels.
fn of_few_bits(color: PhotometricInterpretation, bits: u8) -> Kind {
    let most = u8::MAX >> 8_u8.saturating_sub(bits);
    let row = SIZE.0.saturating_mul(bits.into()).div_ceil(8);
    let data: Vec<u8> = places((row, SIZE.1))
        .map(|(x, y)| sample_at(x, y, 0))
        .collect();
    let strip = Strip {
        size: SIZE,
        data,
        ..Strip::of(color, bits.into(), &[0], &[])
    };
    // The first pixel of a byte is in its highest bits.
    let numbers = strip.data.iter().flat_map(|byte| {
        let shifts = (0..8_u8).step_by(bits.into()).rev();
        shifts.map(move |shift| (byte >> shift) & most)
    });
    let step = u8::MAX.checked_div(most).expect("there is a most");
    let gray = |number: u8| number.wrapping_mul(step);
    let seen = if color == RGBPalette {
        numbers
            .flat_map(|number| COLUMNS.map(|column| column(number)))
            .collect()
    } else if color == WhiteIsZero {
        numbers.map(|number| !gray(number)).collect()
    } else {
        numbers.map(gray).collect()
    };
    (strip, raster(SIZE, seen))
}

/// What libvips 8.19.0 makes of a Lab image in 32-bit floats, see
/// [`in_floats`]. A version that makes other colours fails here until these are
/// recorded again.
const LAB: &[u8] = include_bytes!("../../../../tests/fixtures/remedy_lab_float_srgb.png");

/// A Lab image of 32-bit floats, `lab` giving the lightness, from 0 to 100, and
/// the other two of a [`pixel`]'s samples, and those `extra` as they are.
fn in_floats(extra: &[u16], lab: fn([u16; 3]) -> [f32; 3]) -> Strip {
    let color = CIELab;
    let data = places(SIZE).flat_map(|place| {
        let samples = pixel(color, extra, place);
        let (first, further) = samples.split_first_chunk().expect("there are three");
        let kept = further.iter().copied().map(f32::from);
        let numbers = lab(*first).into_iter().chain(kept);
        numbers.flat_map(f32::to_le_bytes).collect::<Vec<_>>()
    });
    Strip {
        bits: 32,
        format: SampleFormat::IEEEFP,
        data: data.collect(),
        ..Strip::varied(color, 8, extra)
    }
}

/// The colour of three samples of 16 bits, in every step there is: a and b go
/// from -128 to nearly 128.
fn lab_of([lightness, a, b]: [u16; 3]) -> [f32; 3] {
    let from_zero = |sample| f32::from(sample) / 256.0 - 128.0;
    let part = f32::from(lightness) * 100.0 / 65535.0;
    [part, from_zero(a), from_zero(b)]
}

/// The colour that 8-bit `ICCLab` stores as the high bytes of these samples:
/// lightness is stored from 0 to 255, and the zero of the other two at 128.
fn lab_of_icclab(samples: [u16; 3]) -> [f32; 3] {
    let [lightness, a, b] = samples.map(|sample| f32::from(high(sample)));
    [lightness * 100.0 / 255.0, a - 128.0, b - 128.0]
}

/// What inks of 8 `bits` or 16 leave of white: of each of cyan, magenta and
/// yellow what it leaves, times what black leaves, rounded to the nearest, and
/// the high byte of that.
fn left_by_inks([cyan, magenta, yellow, black]: [u16; 4], bits: u16) -> [u8; 3] {
    let white = if bits == 16 { 65_535.0_f64 } else { 255.0_f64 };
    [cyan, magenta, yellow].map(|ink| {
        let left = (white - f64::from(ink)) * (white - f64::from(black)) / white;
        let sample = left.round().to_u16().expect("it is no more than white");
        if bits == 16 {
            high(sample)
        } else {
            sample.to_le_bytes()[0]
        }
    })
}

/// CMYK of 8 `bits` or 16 that no profile describes, with what its inks leave
/// of white.
fn of_cmyk(bits: u16, extra: &[u16]) -> Kind {
    let seen = places(SIZE).flat_map(|place| {
        let samples = pixel(CMYK, extra, place);
        let (inks, _) = samples.split_first_chunk().expect("there are four");
        let at_depth = |ink: u16| if bits == 16 { ink } else { high(ink).into() };
        left_by_inks(inks.map(at_depth), bits)
    });
    (
        Strip::varied(CMYK, bits, extra),
        raster(SIZE, seen.collect()),
    )
}

/// Lab in 32-bit floats, the greatest depth a TIFF gives it, with what libvips
/// makes of it.
fn of_lab(extra: &[u16]) -> Kind {
    (in_floats(extra, lab_of), served(LAB.to_vec()))
}

/// `ICCLab` of 8 bits, with what libvips makes of the same colours in floats.
fn of_icclab() -> Kind {
    let seen = converted("the floats of ICCLab", &in_floats(&[], lab_of_icclab));
    (Strip::varied(IccLab, 8, &[]), seen)
}

/// `bytes`, rows of so many bytes each, in a `compression`.
fn packed(bytes: &[u8], row: usize, compression: CompressionMethod) -> Vec<u8> {
    if compression == CompressionMethod::None {
        return bytes.to_vec();
    }
    if compression == CompressionMethod::ZSTD {
        return packed_by_vips(bytes, row);
    }
    let mut stream = Vec::new();
    if compression == CompressionMethod::LZW {
        Lzw.write_to(&mut stream, bytes)
    } else if compression == CompressionMethod::PackBits {
        // Each row by itself (TIFF 6.0, page 42).
        bytes.chunks(row).try_fold(0, |written, line| {
            let more = Packbits.write_to(&mut stream, line)?;
            Ok(more.saturating_add(written))
        })
    } else {
        Deflate::default().write_to(&mut stream, bytes)
    }
    .expect("the bytes compress");
    stream
}

/// The TIFF that `vips tiffsave` makes of an image, in a `compression` and with
/// the options that follow it.
fn saved(strip: &Strip, compression: &[&str]) -> Vec<u8> {
    let save = ["tiffsave", "in.tif", "made.tif", "--compression"];
    let step = Step::program("vips", &[&save, compression].concat());
    run(("in.tif", &strip.file()), &[step], "made.tif").expect("it is made")
}

/// `bytes` compressed with Zstandard: the strip of a gray image that vips is
/// told to write, whose rows are of so many bytes.
fn packed_by_vips(bytes: &[u8], row: usize) -> Vec<u8> {
    let rows = bytes.len().checked_div(row).expect("a row has bytes");
    let gray = Strip {
        size: (
            row.try_into().expect("a short row"),
            rows.try_into().expect("a few rows"),
        ),
        data: bytes.to_vec(),
        ..Strip::of(BlackIsZero, 8, &[0], &[])
    };
    let file = saved(
        &gray,
        &[
            "zstd",
            "--predictor",
            "none",
            "--tile-height",
            &rows.to_string(),
        ],
    );
    let mut decoder = Decoder::new(Cursor::new(&file)).expect("it is a TIFF");
    let [start, length] = [Tag::StripOffsets, Tag::StripByteCounts].map(|tag| {
        decoder
            .get_tag_unsigned::<usize>(tag)
            .expect("there is one strip")
    });
    let strip = file.iter().skip(start).take(length);
    strip.copied().collect()
}

/// How an image is stored without loss.
#[derive(Clone, Copy)]
enum Lossless {
    /// Its samples as they are, in this compression.
    Plain(CompressionMethod),
    /// Its samples predicted as fits them, and then in this compression.
    Predicted(CompressionMethod),
}

/// Check that the commands an image is told make a copy of its pixels, where it
/// is stored so.
fn assert_copied((plain, pixels): &Kind, how: Lossless) {
    let strip = match how {
        Plain(compression) => plain.compressed(compression, Predictor::None),
        Predicted(compression) => {
            let fitting = if plain.format == SampleFormat::IEEEFP {
                Predictor::FloatingPoint
            } else {
                Predictor::Horizontal
            };
            plain.compressed(compression, fitting)
        }
    };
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
    copy_of(&what, &strip.file(), pixels);
}

#[rstest]
#[case(BlackIsZero, &[])]
#[case(BlackIsZero, &[ALPHA])]
#[case(BlackIsZero, &[MULTIPLIED])]
#[case(BlackIsZero, &[MULTIPLIED, FURTHER])]
#[case(BlackIsZero, &[FURTHER])]
#[case(BlackIsZero, &[ALPHA, FURTHER])]
#[case(WhiteIsZero, &[])]
#[case(WhiteIsZero, &[ALPHA])]
#[case(WhiteIsZero, &[FURTHER])]
#[case(WhiteIsZero, &[ALPHA, FURTHER])]
#[case(RGB, &[])]
#[case(RGB, &[ALPHA])]
#[case(RGB, &[MULTIPLIED])]
#[case(RGB, &[FURTHER])]
#[case(RGB, &[ALPHA, FURTHER])]
#[case(RGB, &[MULTIPLIED, FURTHER])]
#[case(RGB, &[FURTHER, FURTHER])]
fn the_commands_told_copy_gray_and_rgb(
    #[values(8, 16)] bits: u16,
    #[case] color: PhotometricInterpretation,
    #[case] extra: &[u16],
    #[values(
        Plain(CompressionMethod::None),
        Plain(CompressionMethod::LZW),
        Predicted(CompressionMethod::LZW),
        Plain(CompressionMethod::Deflate),
        Predicted(CompressionMethod::Deflate),
        Plain(CompressionMethod::OldDeflate),
        Predicted(CompressionMethod::OldDeflate),
        Plain(CompressionMethod::ZSTD),
        Predicted(CompressionMethod::ZSTD),
        Plain(CompressionMethod::PackBits)
    )]
    how: Lossless,
) {
    assert_copied(&gray_or_rgb(color, bits, extra), how);
}

/// No predictor fits samples of fewer than 8 bits.
#[rstest]
fn the_commands_told_copy_few_bits(
    #[values(BlackIsZero, WhiteIsZero, RGBPalette)] color: PhotometricInterpretation,
    #[values(1, 2, 4)] bits: u8,
    #[values(
        Plain(CompressionMethod::None),
        Plain(CompressionMethod::LZW),
        Plain(CompressionMethod::Deflate),
        Plain(CompressionMethod::OldDeflate),
        Plain(CompressionMethod::ZSTD),
        Plain(CompressionMethod::PackBits)
    )]
    how: Lossless,
) {
    assert_copied(&of_few_bits(color, bits), how);
}

#[rstest]
fn the_commands_told_copy_a_palette_of_8_bits(
    #[values(
        Plain(CompressionMethod::None),
        Plain(CompressionMethod::LZW),
        Predicted(CompressionMethod::LZW),
        Plain(CompressionMethod::Deflate),
        Predicted(CompressionMethod::Deflate),
        Plain(CompressionMethod::OldDeflate),
        Predicted(CompressionMethod::OldDeflate),
        Plain(CompressionMethod::ZSTD),
        Predicted(CompressionMethod::ZSTD),
        Plain(CompressionMethod::PackBits)
    )]
    how: Lossless,
) {
    assert_copied(&of_few_bits(RGBPalette, 8), how);
}

#[rstest]
#[case(16, &[])]
#[case(16, &[FURTHER])]
#[case(8, &[])]
#[case(8, &[FURTHER])]
fn the_commands_told_copy_inks(
    #[case] bits: u16,
    #[case] extra: &[u16],
    #[values(
        Plain(CompressionMethod::None),
        Plain(CompressionMethod::LZW),
        Predicted(CompressionMethod::LZW),
        Plain(CompressionMethod::Deflate),
        Predicted(CompressionMethod::Deflate),
        Plain(CompressionMethod::OldDeflate),
        Predicted(CompressionMethod::OldDeflate),
        Plain(CompressionMethod::ZSTD),
        Predicted(CompressionMethod::ZSTD),
        Plain(CompressionMethod::PackBits)
    )]
    how: Lossless,
) {
    assert_copied(&of_cmyk(bits, extra), how);
}

#[rstest]
fn a_copy_of_lab_is_the_deepest_routes(
    #[values(&[], &[FURTHER])] extra: &[u16],
    #[values(
        Plain(CompressionMethod::None),
        Plain(CompressionMethod::LZW),
        Predicted(CompressionMethod::LZW),
        Plain(CompressionMethod::Deflate),
        Predicted(CompressionMethod::Deflate),
        Plain(CompressionMethod::OldDeflate),
        Predicted(CompressionMethod::OldDeflate),
        Plain(CompressionMethod::ZSTD),
        Predicted(CompressionMethod::ZSTD),
        Plain(CompressionMethod::PackBits)
    )]
    how: Lossless,
) {
    assert_copied(&of_lab(extra), how);
}

#[rstest]
fn a_copy_of_icclab_is_the_deepest_routes(
    #[values(
        Plain(CompressionMethod::None),
        Plain(CompressionMethod::LZW),
        Predicted(CompressionMethod::LZW),
        Plain(CompressionMethod::Deflate),
        Predicted(CompressionMethod::Deflate),
        Plain(CompressionMethod::OldDeflate),
        Predicted(CompressionMethod::OldDeflate),
        Plain(CompressionMethod::ZSTD),
        Predicted(CompressionMethod::ZSTD),
        Plain(CompressionMethod::PackBits)
    )]
    how: Lossless,
) {
    assert_copied(&of_icclab(), how);
}

/// Check that the commands a gray TIFF is told make a copy of its pixels, and of
/// their inverse where the same stream says its zero is white.
fn assert_copied_either_way(what: &str, file: Vec<u8>, pixels: &Raster) {
    copy_of(what, &file, pixels);
    let white = retagged(file, Tag::PhotometricInterpretation, &[1, 0], &[0, 0]);
    let inverse = pixels.data().iter().map(|sample| !sample).collect();
    copy_of(
        &format!("{what}, 0 as white"),
        &white,
        &raster(SIZE, inverse),
    );
}

#[test]
fn the_commands_told_copy_fax() {
    let (bitonal, pixels) = of_few_bits(BlackIsZero, 1);
    let fax = saved(&bitonal, &["ccittfax4", "--bitdepth", "1"]);
    assert_copied_either_way("fax", fax, &pixels);
}

#[test]
fn the_commands_told_copy_webp() {
    let colours = Strip::varied(RGB, 8, &[]);
    let web = saved(&colours, &["webp", "--lossless"]);
    copy_of("WebP", &web, &raster(SIZE, colours.data));
}

/// An image in one JPEG as vips writes it `how` it is told, in a strip, and its
/// pixels: this server reads the same JPEG from a tile.
fn in_a_jpeg(color: PhotometricInterpretation, how: &[&str]) -> (Vec<u8>, Raster) {
    let strip = Strip::varied(color, 8, &[]);
    let in_a_strip = saved(&strip, &[how, &["--tile-height", "256"]].concat());
    let in_a_tile = saved(
        &strip,
        &[
            how,
            &["--tile", "--tile-width", "256", "--tile-height", "256"],
        ]
        .concat(),
    );
    (in_a_strip, served(in_a_tile))
}

#[test]
fn the_commands_told_copy_a_gray_jpeg() {
    let (file, pixels) = in_a_jpeg(BlackIsZero, &["jpeg"]);
    assert_copied_either_way("a gray JPEG", file, &pixels);
}

/// At a quality of 90 it is of RGB, and below it of luma and chroma.
#[rstest]
fn the_commands_told_copy_a_jpeg_of_colours(
    #[values(&["jpeg"][..], &["jpeg", "--Q", "90"])] how: &[&str],
) {
    let (file, pixels) = in_a_jpeg(RGB, how);
    copy_of(&how.join(" "), &file, &pixels);
}

#[test]
fn the_commands_told_copy_a_jpeg_of_inks() {
    let (file, pixels) = in_a_jpeg(CMYK, &["jpeg"]);
    copy_of("CMYK, jpeg", &file, &pixels);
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

/// A TIFF of a CMYK image of this `size`, in tiles whose bytes are compressed.
/// Its inks are those of [`Strip::varied`], which come again every 256 pixels.
fn cmyk(size: (u16, u16), tile: (u16, u16), planes: PlanarConfiguration) -> Vec<u8> {
    let inks = Strip::varied(CMYK, 8, &[]).data;
    let lines: Vec<_> = inks.as_chunks::<4>().0.chunks(256).collect();
    // The channels a tile holds: each its own, or all of them.
    let held: Vec<Vec<usize>> = if planes == Planar {
        (0..4).map(|channel| vec![channel]).collect()
    } else {
        vec![(0..4).collect()]
    };
    let starts = |side: u16, step: u16| (0..side).step_by(step.into()).map(usize::from);
    let corners: Vec<_> = starts(size.1, tile.1)
        .flat_map(|top| starts(size.0, tile.0).map(move |left| (left, top)))
        .collect();
    let tile_of = |channels: &[usize], (left, top): (usize, usize)| {
        let samples: Vec<u8> = lines
            .iter()
            .cycle()
            .skip(top % 256)
            .take(tile.1.into())
            .flat_map(|line| line.iter().cycle().skip(left % 256).take(tile.0.into()))
            .flat_map(|pixel| channels.iter().filter_map(|&channel| pixel.get(channel)))
            .copied()
            .collect();
        let mut stream = Vec::new();
        Deflate::default()
            .write_to(&mut stream, &samples)
            .expect("the tile compresses");
        stream
    };
    let tiles = held
        .iter()
        .flat_map(|channels| corners.iter().map(|&corner| tile_of(channels, corner)))
        .collect();
    file_of(&[TiledImage {
        size,
        tile,
        color: CMYK,
        samples: 4,
        planes,
        compression: CompressionMethod::Deflate,
        tiles,
        ..TiledImage::gray((16, 16), |_, _| 0)
    }])
}

/// The pixels of a [`cmyk`] of this `size`, by those of `one`, which is 256 by
/// 256 of them.
fn repeated(one: &Raster, size: (u16, u16)) -> Raster {
    let (pixels, _) = one.data().as_chunks::<3>();
    let rows: Vec<_> = pixels.chunks(256).collect();
    let lines = rows.iter().cycle().take(size.1.into());
    let data = lines.flat_map(|line| line.iter().cycle().take(size.0.into()));
    raster(size, data.flatten().copied().collect())
}

/// The pixels of a [`cmyk`] of this `size`.
fn of_inks(size: (u16, u16)) -> Raster {
    let (_, one) = of_cmyk(8, &[]);
    repeated(&one, size)
}

/// What a TIFF is told when no test shows that commands alone keep its pixels.
fn told_in_words() -> Remedy {
    remedy_of(outside_the_matrix("a TIFF", TIFF_INPUT))
}

/// Check that a TIFF is told to be made plain first, and then the commands that
/// [`the_command_after_the_words_is_run`] runs. What Windows adds is
/// [`a_command_for_arithmetic_coding_says_where_it_runs`]'s.
fn assert_told_in_words(file: &[u8], what: &str) {
    let told = told_of(file).told(false);
    assert_eq!(told, told_in_words().told(false), "{what}");
}

/// Files of kinds that are named, but not as these are compressed, and what
/// each is.
fn unproven_compressions() -> Vec<(Vec<u8>, String)> {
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
        // libvips converts the luma and chroma of this one by other weights.
        (RGB, 8, &[0, 0, 0], &[], jpeg_2000),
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
    let rows = [
        (ItuLab, 8, &[100, 168, 72][..], &[][..]),
        (IccLab, 16, &[25_700, 43_176, 18_504], &[]),
        (IccLab, 8, &[100, 168, 72, 200], &[ALPHA]),
        // libvips loads other colours than these are.
        (CIELab, 8, &[100, 40, 200], &[]),
        (CIELab, 8, &[100, 40, 200, 9], &[FURTHER]),
        (CIELab, 8, &[100, 40, 200, 128], &[ALPHA]),
        (CIELab, 8, &[50, 20, 228, 128], &[MULTIPLIED]),
        (CIELab, 16, &[30_000, 3000, 60_000], &[]),
        (CIELab, 16, &[30_000, 3000, 60_000, 9], &[FURTHER]),
        (CIELab, 16, &[30_000, 3000, 60_000, 51_400], &[ALPHA]),
        // It lays no inks over white paper.
        (CMYK, 8, &[5, 30, 55, 10, 128], &[ALPHA]),
        (CMYK, 8, &[5, 30, 55, 10, 128, 9], &[ALPHA, FURTHER]),
        (CMYK, 8, &[5, 30, 55, 10, 128], &[MULTIPLIED]),
        // It makes these white.
        (WhiteIsZero, 8, &[100, 128], &[MULTIPLIED]),
        (WhiteIsZero, 8, &[100, 128, 9], &[MULTIPLIED, FURTHER]),
        (WhiteIsZero, 16, &[25_700, 32_896], &[MULTIPLIED]),
        // The alpha is not the first sample after the colour, or not alone.
        (RGB, 8, &[200, 100, 50, 9, 128], &[FURTHER, ALPHA]),
        (RGB, 8, &[200, 100, 50, 9, 128], &[FURTHER, MULTIPLIED]),
        (RGB, 8, &[200, 100, 50, 128, 128], &[ALPHA, ALPHA]),
        (CIELab, 8, &[100, 40, 200, 200, 9], &[ALPHA, FURTHER]),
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
    for (color, bits, format) in [
        (RGB, 16, SampleFormat::Int),
        (RGB, 16, SampleFormat::IEEEFP),
        (CIELab, 8, SampleFormat::Int),
        (CIELab, 16, SampleFormat::Int),
    ] {
        let strip = Strip {
            format,
            ..Strip::of(color, bits, &[1, 2, 3], &[])
        };
        assert_told_in_words(&strip.file(), &format!("{color:?}, {bits} {format:?} bits"));
    }
    let floats_with_alpha = in_floats(&[ALPHA], lab_of).file();
    assert_told_in_words(&floats_with_alpha, "CIELab in floats, with alpha");
    for (file, what) in unproven_compressions() {
        assert_told_in_words(&file, &what);
    }
    assert_told_in_words(&half_chroma(), "subsampled chroma, no JPEG");
}

/// A gray or an RGB image of [`SIZE`], a TIFF of it in one strip.
fn plain_in_a_strip(color: PhotometricInterpretation) -> Vec<u8> {
    Strip::varied(color, 8, &[]).file()
}

/// The image of [`plain_in_a_strip`], a TIFF of it in tiles.
fn plain_in_tiles(color: PhotometricInterpretation) -> Vec<u8> {
    let plane =
        |channel| TiledImage::gray(SIZE, move |x, y| sample_at(x.into(), y.into(), channel));
    let image = if color == RGB {
        let [reds, greens, blues] = [0, 1, 2].map(plane);
        let tiles = reds.tiles.iter().zip(&greens.tiles).zip(&blues.tiles);
        TiledImage {
            color,
            samples: 3,
            tiles: tiles
                .map(|((red, green), blue)| woven(&[red, green, blue].map(Vec::clone)))
                .collect(),
            ..TiledImage::gray(SIZE, |_, _| 0)
        }
    } else {
        plane(0)
    };
    file_of(&[image])
}

#[rstest]
fn the_command_after_the_words_is_run(
    #[values(BlackIsZero, RGB)] color: PhotometricInterpretation,
    #[values(plain_in_a_strip, plain_in_tiles)] stored: fn(PhotometricInterpretation) -> Vec<u8>,
) {
    let told = told_in_words();
    assert_eq!(told.first, Some(MADE_PLAIN));
    let pixels = raster(SIZE, Strip::varied(color, 8, &[]).data);
    let commands = after_the_words(&told);
    remedied("8 bits", &stored(color), &commands, &Held::Whole(&pixels));
}

/// The layout alone is in the way of these: planes, and tiles too large.
#[rstest]
#[case::planes((128, 128), Planar)]
#[case::large_tiles((8192, 8192), Chunky)]
fn the_command_after_a_layout_is_stored_plainly_is_run(
    #[case] tile: (u16, u16),
    #[case] planes: PlanarConfiguration,
) {
    let size = (100, 90);
    let remedy = told_of(&cmyk(size, tile, planes));
    assert_eq!(remedy.first, Some(STORED_PLAINLY));
    let stored_anew = cmyk(size, (256, 256), Chunky);
    let pixels = of_inks(size);
    let commands = after_the_words(&remedy);
    remedied("CMYK", &stored_anew, &commands, &Held::Whole(&pixels));
}

/// A TIFF whose luma is 100 and whose chroma, 90 and 200, is stored once to
/// every two by two pixels, in a tile that no JPEG compresses.
fn half_chroma() -> Vec<u8> {
    let file = file_of(&[TiledImage {
        tile: (32, 32),
        color: YCbCr,
        samples: 3,
        tiles: vec![[100, 100, 100, 100, 90, 200].repeat(256)],
        ..TiledImage::gray((32, 32), |_, _| 0)
    }]);
    retagged(file, Tag::ChromaSubsampling, &[1, 0, 1, 0], &[2, 0, 2, 0])
}

#[test]
fn a_predictor_of_no_known_number_is_corrupt_and_told_no_command() {
    let strip = Strip::of(RGB, 8, &[200, 100, 50], &[]);
    let file = retagged(strip.file(), Tag::Predictor, &[1, 0], &[5, 0]);
    let refusal = refused(&file);
    assert_eq!(
        refusal.to_string(),
        "corrupt master: format error: unknown predictor \u{201c}5\u{201d} encountered"
    );
}

#[rstest]
// A side over twice the image's longer one, rounded up to 256.
#[case::wide_and_high((100, 90), (256, 256), (272, 272))]
#[case::wide((90, 100), (256, 16), (272, 16))]
#[case::wide_and_high_for_a_large_image((700, 500), (1536, 1536), (1552, 1552))]
#[case::high((500, 700), (16, 1536), (16, 1552))]
#[case::over_8192((5000, 16), (8192, 16), (8208, 16))]
#[case::no_side_a_multiple_of_16((100, 90), (32, 32), (24, 24))]
#[case::width_no_multiple_of_16((100, 90), (32, 32), (24, 32))]
#[case::height_no_multiple_of_16((100, 90), (32, 32), (32, 24))]
// 99,999,744 bytes to a tile, and 100,320,256: no CMYK tile of sides that are
// multiples of 16 has 100,000,000.
#[case::bytes((2600, 2600), (5008, 4992), (5008, 5008))]
fn the_words_follow_what_libvips_reads_of_a_tile(
    #[case] size: (u16, u16),
    #[case] read: (u16, u16),
    #[case] unread: (u16, u16),
) {
    let file = cmyk(size, read, Chunky);
    let commands = told_of(&file);
    let held = of_inks(size);
    remedied("CMYK", &file, &commands, &Held::Whole(&held));
    // Stored anew, it is still CMYK, and takes the same commands.
    let remedy = told_of(&cmyk(size, unread, Chunky));
    assert_eq!(remedy.first, Some(STORED_PLAINLY));
    assert_eq!(after_the_words(&remedy), commands);
}

#[test]
fn the_words_follow_what_libvips_reads_of_planes() {
    for (planes, first) in [(Chunky, None), (Planar, Some(STORED_PLAINLY))] {
        let file = cmyk((100, 90), (128, 128), planes);
        assert_eq!(told_of(&file).first, first, "{planes:?}");
    }
}

/// An RGB image in one tile.
fn one_tile() -> Vec<u8> {
    file_of(&[TiledImage {
        color: RGB,
        samples: 3,
        tiles: vec![[200, 100, 50].repeat(256)],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }])
}

/// An RGB image in one strip.
fn one_strip() -> Vec<u8> {
    Strip::of(RGB, 8, &[200, 100, 50], &[]).file()
}

#[rstest]
#[case::a_tile(one_tile, Tag::TileOffsets)]
#[case::a_strip(one_strip, Tag::StripOffsets)]
fn a_master_libvips_cannot_decode_ends_its_command_in_failure(
    #[case] sound: fn() -> Vec<u8>,
    #[case] tag: Tag,
) {
    let Commands {
        input,
        in_order,
        output,
        windows: _,
    } = Commands::direct(TIFF_INPUT);
    let converted = |file: &[u8]| run((input, file), &in_order, output);
    converted(&sound()).expect("the sound file is converted");
    // The pixels are right after the header of the file, and then said to be
    // past its end.
    let cut = retagged(sound(), tag, &[8, 0, 0, 0], &[0, 0, 0, 1]);
    converted(&cut).expect_err("the cut file is not converted");
}

/// A 16×16 gray image in one tile, which is a JPEG that ends after its frame
/// header, the `marker` and the `bits` to a sample of which are these.
fn of_a_frame(marker: u8, bits: u8) -> TiledImage {
    let jpeg = [
        0xFF, 0xD8, 0xFF, marker, 0, 0x0B, bits, 0, 0x10, 0, 0x10, 1, 1, 0x11, 0,
    ];
    TiledImage {
        compression: CompressionMethod::ModernJPEG,
        tiles: vec![jpeg.to_vec()],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }
}

/// The refusal of a tile of image `ifd` for this `fault`.
fn refusal_of_tiles(ifd: usize, fault: &str) -> String {
    format!(
        "unsupported master: IFD {ifd} has tiles of {fault}, which is not read \u{2014} export it \
        again from its source"
    )
}

/// Check that these `images` open as a pyramid, and that a request for the first
/// tile of the last of them is refused for the `fault` of that tile.
fn assert_never_served(images: &[TiledImage], fault: &str) {
    let mut tiff = TiffPyramid::open(Cursor::new(file_of(images)), &Engine::default())
        .expect("no tile is read");
    let ifd = images.len().saturating_sub(1);
    let answer = tiff.decode_region(ifd, 0, 0, NonZeroU32::MIN, NonZeroU32::MIN);
    assert_eq!(
        answer.map_err(|err| err.to_string()),
        Err(refusal_of_tiles(ifd, fault))
    );
}

#[test]
fn a_tiff_of_lossless_arithmetic_tiles_is_never_served() {
    let fault = "lossless JPEG in arithmetic coding";
    assert_never_served(&[of_a_frame(0xCB, 8)], fault);
}

#[rstest]
fn a_tiff_of_hierarchical_tiles_is_never_served(
    #[values(0xC5, 0xC6, 0xC7, 0xCD, 0xCE, 0xCF, 0xDE)] marker: u8,
) {
    assert_never_served(&[of_a_frame(marker, 8)], "hierarchical JPEG");
}

#[rstest]
#[case(0xC1, 12)]
#[case(0xC3, 9)]
#[case(0xCA, 12)]
fn a_tiff_of_tiles_of_more_than_8_bits_is_never_served(#[case] marker: u8, #[case] bits: u8) {
    let fault = format!("JPEG of {bits}-bit samples");
    assert_never_served(&[of_a_frame(marker, bits)], &fault);
}

#[test]
fn a_refused_tile_of_a_level_is_named_by_its_image() {
    let level = TiledImage {
        kind: Some(1),
        size: (8, 8),
        ..of_a_frame(0xCB, 8)
    };
    let fault = "lossless JPEG in arithmetic coding";
    assert_never_served(&[of_a_frame(0xC0, 8), level], fault);
}

/// The second tile is the right half of a gray image, or the green of an RGB
/// one, whose planes have a tile each.
#[rstest]
#[case::of_pixels(BlackIsZero, 1, 32, 2)]
#[case::of_a_plane(RGB, 3, 16, 3)]
fn a_refused_tile_behind_another_first_tile_is_not_served(
    #[case] color: PhotometricInterpretation,
    #[case] samples: u16,
    #[case] width: u16,
    #[case] count: usize,
) {
    let mut sound = Vec::new();
    jpeg_encoder::Encoder::new(&mut sound, 90)
        .encode(&[7; 256], 16, 16, jpeg_encoder::ColorType::Luma)
        .expect("the samples encode");
    let [refused] = <[_; 1]>::try_from(of_a_frame(0xCB, 8).tiles).expect("one tile");
    let file = file_of(&[TiledImage {
        size: (width, 16),
        color,
        samples,
        planes: Planar,
        tiles: [sound.clone(), refused, sound]
            .into_iter()
            .take(count)
            .collect(),
        ..of_a_frame(0xC0, 8)
    }]);
    let mut tiff =
        TiffPyramid::open(Cursor::new(file), &Engine::default()).expect("no tile is read");
    assert_eq!(
        tiff.decode_region(0, 0, 0, nonzero(width.into()), nonzero(16))
            .map_err(|err| err.to_string()),
        Err(refusal_of_tiles(0, "lossless JPEG in arithmetic coding"))
    );
}

/// A 16×16 lossless JPEG whose components are of these `samplings`, and are in
/// one scan, where each factor is 1 or 2, or in one each, where they `are_apart`
/// and their samplings are equal.
///
/// Every sample is 4 to 7 more or less than the one it is predicted from, the
/// one before it in its row, or above it where it is the first. So each is coded
/// in four bits, the first of them clear: no byte of them is a marker's.
fn lossless_jpeg(samplings: &[u8], are_apart: bool) -> Vec<u8> {
    let difference = |number: u8, x: u8, y: u8| {
        let along = if x == 0 { y } else { x };
        let size = x.wrapping_mul(3).wrapping_add(y).wrapping_add(number) % 4;
        if along.is_multiple_of(2) {
            size | 4
        } else {
            3 ^ size
        }
    };
    let segment = |marker: u8, body: &[u8]| {
        let length = u16::try_from(body.len().saturating_add(2)).expect("it is short");
        [&[0xFF, marker], length.to_be_bytes().as_slice(), body].concat()
    };
    let components: Vec<(u8, u8)> = (0..).zip(samplings.iter().copied()).collect();
    let count = u8::try_from(components.len()).expect("they are few");
    let mut frame = vec![8, 0, 16, 0, 16, count];
    frame.extend(
        components
            .iter()
            .flat_map(|(number, sampling)| [*number, *sampling, 0]),
    );
    let mut jpeg = [
        vec![0xFF, 0xD8],
        // One code, a clear bit: a difference of three bits follows.
        segment(
            0xC4,
            &[0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3],
        ),
        segment(0xC3, &frame),
    ]
    .concat();
    // A scan of one component has one sample to a unit, however it is sampled.
    let factors = |sampling: u8| {
        if are_apart {
            (1, 1)
        } else {
            (sampling >> 4_i32, sampling & 15)
        }
    };
    let units = |factor: fn((u8, u8)) -> u8| {
        let is_doubled = samplings
            .iter()
            .any(|sampling| factor(factors(*sampling)) == 2);
        if is_doubled { 8 } else { 16 }
    };
    let (columns, rows) = (units(|(across, _)| across), units(|(_, down)| down));
    let together = if are_apart { 1 } else { components.len() };
    for scan in components.chunks(together) {
        let mut header = vec![u8::try_from(scan.len()).expect("they are few")];
        header.extend(scan.iter().flat_map(|(number, _)| [*number, 0]));
        header.extend([1, 0, 0]);
        jpeg.extend(segment(0xDA, &header));
        let mut coded = Vec::new();
        for (top, left) in (0..rows).flat_map(|top| (0..columns).map(move |left| (top, left))) {
            for (number, sampling) in scan {
                let (wide, high) = factors(*sampling);
                for (down, across) in (0..high).flat_map(|y| (0..wide).map(move |x| (y, x))) {
                    let x = wide.wrapping_mul(left).wrapping_add(across);
                    let y = high.wrapping_mul(top).wrapping_add(down);
                    coded.push(difference(*number, x, y));
                }
            }
        }
        let (pairs, _) = coded.as_chunks();
        jpeg.extend(pairs.iter().map(|[high, low]| (high << 4_i32) | low));
    }
    jpeg.extend([0xFF, 0xD9]);
    jpeg
}

/// A 16×16 image in one tile, this `jpeg`, whose pixels are of this `color`, and
/// of alpha where they have more `samples` than it.
fn of_a_jpeg(color: PhotometricInterpretation, samples: u16, jpeg: Vec<u8>) -> TiledImage {
    TiledImage {
        color,
        samples,
        extra: (samples > colours_of(color).into()).then_some(ALPHA),
        compression: CompressionMethod::ModernJPEG,
        tiles: vec![jpeg],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }
}

/// The TIFF `file`, opened, which reads none of its tiles.
fn opened_tiff(file: Vec<u8>) -> TiffPyramid<Cursor<Vec<u8>>> {
    TiffPyramid::open(Cursor::new(file), &Engine::default()).expect("no tile is read")
}

/// The refusal of the first pixel of a `master`.
fn refusal_of_a_pixel(master: &mut dyn Master) -> CodecError {
    let pixel = CropRect {
        x: 0,
        y: 0,
        width: NonZeroU32::MIN,
        height: NonZeroU32::MIN,
    };
    master
        .decode_crop(pixel, (NonZeroU32::MIN, NonZeroU32::MIN))
        .expect_err("the tile is refused")
}

const LUMA_AND_CHROMA: &str = "whose components are luma and chroma";
const SUBSAMPLED: &str = "whose components are subsampled";
const APART: &str = "whose components are not in one scan";
const OVERFULL: &str = "with more samples to a unit than a scan may have";
const SEVERAL: &str = "with several samples of each component to a unit";

/// libvips reads some of them. Those are copied by the command, and the copy has
/// the pixels that libvips reads.
#[rstest]
#[case::ycbcr(YCbCr, &[0x11; 3], false, LUMA_AND_CHROMA, false)]
#[case::subsampled_ycbcr(YCbCr, &[0x22, 0x11, 0x11], false, LUMA_AND_CHROMA, false)]
#[case::two(BlackIsZero, &[0x11; 2], false, "of 2 components", false)]
#[case::four_in_inks(CMYK, &[0x11; 4], false, "of 4 components", true)]
#[case::subsampled_inks(CMYK, &[0x22, 0x11, 0x11, 0x22], false, "of 4 components", true)]
#[case::inks_apart(CMYK, &[0x11; 4], true, "of 4 components", true)]
#[case::four_not_in_inks(RGB, &[0x11; 4], false, "of 4 components", false)]
#[case::subsampled(RGB, &[0x22, 0x11, 0x11], false, SUBSAMPLED, true)]
#[case::a_scan_to_each(RGB, &[0x11; 3], true, APART, true)]
#[case::a_scan_to_each_of_equal_factors(RGB, &[0x22; 3], true, APART, true)]
#[case::a_scan_to_each_of_sixteen_samples(RGB, &[0x44; 3], true, APART, true)]
#[case::two_samples_of_each(RGB, &[0x21; 3], false, SEVERAL, true)]
#[case::twelve_samples_to_a_unit(RGB, &[0x22; 3], false, OVERFULL, false)]
#[case::sixteen_samples_of_inks_to_a_unit(CMYK, &[0x22; 4], false, OVERFULL, false)]
#[case::ten_samples_of_inks_to_a_unit(CMYK, &[0x22, 0x22, 0x11, 0x11], false, "of 4 components", true)]
fn a_lossless_tile_outside_the_served_shapes_is_refused_by_name(
    #[case] color: PhotometricInterpretation,
    #[case] samplings: &[u8],
    #[case] are_apart: bool,
    #[case] shape: &str,
    #[case] is_read_by_vips: bool,
) {
    let samples = u16::try_from(samplings.len()).expect("they are few");
    let file = file_of(&[of_a_jpeg(
        color,
        samples,
        lossless_jpeg(samplings, are_apart),
    )]);
    let refusal = refusal_of_a_pixel(&mut opened_tiff(file.clone()));
    let said = format!(
        "unsupported master: IFD 0 has tiles of lossless JPEG {shape}, which is not read \u{2014} "
    );
    assert!(refusal.to_string().starts_with(&said), "{refusal}");
    let remedy = remedy_of(refusal);
    if is_read_by_vips {
        let read = Strip {
            size: (16, 16),
            data: read_by_vips(&file, &[]),
            ..Strip::of(color, 8, &vec![0; samples.into()], &[])
        };
        remedied(shape, &file, &remedy, &Held::Whole(&served(read.file())));
    } else {
        assert_eq!(remedy, Remedy::words("export it again from its source"));
        let read = [Step::program(
            "vips",
            &["rawsave", &strictly(TIFF_INPUT), "samples.raw"],
        )];
        run((TIFF_INPUT, &file), &read, "samples.raw").expect_err("libvips does not read it");
    }
}

/// The shapes are those of the committed ones, from the encoder of the refused.
#[rstest]
#[case::gray(BlackIsZero, 1)]
#[case::gray_whose_zero_is_white(WhiteIsZero, 1)]
#[case::rgb(RGB, 3)]
fn a_lossless_tile_of_a_served_shape_has_libvips_pixels(
    #[case] color: PhotometricInterpretation,
    #[case] samples: u16,
) {
    let jpeg = lossless_jpeg(&vec![0x11; samples.into()], false);
    let file = file_of(&[of_a_jpeg(color, samples, jpeg)]);
    let read = raster((16, 16), read_by_vips(&file, &[]));
    assert_same("lossless", &served(file), &read);
}

#[test]
fn the_command_of_a_refused_tile_is_of_its_page() {
    let inks = of_a_jpeg(CMYK, 4, lossless_jpeg(&[0x11; 4], false));
    let file = file_of(&[TiledImage::gray((16, 16), |_, _| 0), inks]);
    let mut page =
        open_page(Cursor::new(file), nonzero(2), &Engine::default()).expect("no tile is read");
    let refusal = refusal_of_a_pixel(page.as_mut());
    let said = "unsupported master: IFD 1 has tiles of lossless JPEG of 4 components, ";
    assert!(refusal.to_string().starts_with(said), "{refusal}");
    assert_eq!(
        remedy_of(refusal).told(false),
        "convert with: vips tiffsave \"in.tif[fail_on=warning,page=1]\" out.tif --tile --pyramid \
        --compression deflate"
    );
}

/// The first ends inside its frame header, and the other before its scan.
#[rstest]
#[case(40)]
#[case(43)]
fn a_lossless_tile_that_ends_before_its_pixels_is_corrupt(#[case] length: usize) {
    let mut jpeg = lossless_jpeg(&[0x11; 3], false);
    jpeg.truncate(length);
    assert!(jpeg.len() == length && !jpeg.contains(&0xDA), "{jpeg:X?}");
    let file = file_of(&[of_a_jpeg(RGB, 3, jpeg)]);
    let refusal = refusal_of_a_pixel(&mut opened_tiff(file));
    assert!(
        refusal.to_string().starts_with("corrupt master: "),
        "{refusal}"
    );
}

/// A file that says it is a TiB long, and whose tile, right after its header,
/// is not to be read.
struct Vast(Cursor<Vec<u8>>);

impl Read for Vast {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.0.position() == 8 {
            return Err(io::Error::other("the tile is read"));
        }
        self.0.read(buf)
    }
}

impl Seek for Vast {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        if pos == SeekFrom::End(0) {
            return Ok(1 << 40_i32);
        }
        self.0.seek(pos)
    }
}

#[rstest]
#[case::at_the_limit(0, "the tile is read")]
#[case::past_it(1, "decoder limits exceeded")]
fn a_tile_past_the_readers_limit_is_refused_unread(#[case] past: usize, #[case] refusal: &str) {
    let limit = Limits::default().decoding_buffer_size;
    let length = u32::try_from(limit.saturating_add(past)).expect("a TIFF can state it");
    let file = retagged(
        file_of(&[of_a_frame(0xCB, 8)]),
        Tag::TileByteCounts,
        &[15, 0, 0, 0],
        &length.to_le_bytes(),
    );
    let mut tiff =
        TiffPyramid::open(Vast(Cursor::new(file)), &Engine::default()).expect("no tile is read");
    let answer = tiff.decode_region(0, 0, 0, NonZeroU32::MIN, NonZeroU32::MIN);
    assert_eq!(
        answer.map_err(|err| err.to_string()),
        Err(format!("corrupt master: {refusal}"))
    );
}

/// It is advised where the image is large.
#[rstest]
#[case::sequential(include_bytes!("../../../../tests/fixtures/jpeg_tiff_arithmetic.tif"))]
#[case::progressive(include_bytes!(
    "../../../../tests/fixtures/jpeg_tiff_arithmetic_progressive.tif"
))]
#[cfg_attr(windows, ignore = "libvips' builds for Windows have no such decoder")]
fn the_command_of_a_tiff_of_arithmetic_tiles_copies_its_pixels(#[case] file: &[u8]) {
    let mut tiff =
        TiffPyramid::open(Cursor::new(file), &Engine::default()).expect("the master opens");
    let pixels = whole(&mut tiff);
    remedied(
        "arithmetic tiles",
        file,
        &tiff.remedy,
        &Held::Whole(&pixels),
    );
}

/// An image that is said to be a version of the one before it, 100 by 90, and
/// is of another shape.
fn misshapen() -> TiledImage {
    TiledImage::reduced((16, 16), 7)
}

/// An image that is said to be a version of the one before it, 100 by 90, and
/// is of another colour.
fn inked() -> TiledImage {
    TiledImage {
        color: CMYK,
        samples: 4,
        ..TiledImage::reduced((50, 45), 0)
    }
}

#[rstest]
fn a_conversion_compresses_and_keeps_the_pixels(
    #[values(misshapen, inked)] second: fn() -> TiledImage,
) {
    let sample = |x: u16, y: u16| sample_at(x.into(), y.into(), 0);
    let samples = (0..90).flat_map(|y| (0..100).map(move |x| sample(x, y)));
    let own = raster((100, 90), samples.collect());
    let file = file_of(&[TiledImage::gray((100, 90), sample), second()]);
    let copy = copy_of("two images", &file, &own);
    let compression = Decoder::new(Cursor::new(copy.file))
        .and_then(|mut decoder| decoder.get_tag_unsigned::<u16>(Tag::Compression));
    assert_eq!(
        compression.expect("the copy is a TIFF"),
        CompressionMethod::Deflate.to_u16()
    );
}

#[test]
fn a_large_tiled_tiff_with_one_level_is_advised() {
    let what = "large TIFF with one level: zoomed-out requests decode every tile they cover";
    let sample = |x: u16, y: u16| sample_at(x.into(), y.into(), 0);
    let opened = |image: TiledImage| {
        let file = file_of(&[image]);
        let master = open_master(
            Cursor::new(file.clone()),
            DEFAULT_MAX_DECODE_PIXELS,
            &Engine::default(),
        )
        .expect("the master is served");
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
        color: RGB,
        samples: 3,
        planes: Planar,
        tiles: [plane.tiles.as_slice(); 3].concat(),
        ..plane
    });
    let in_words = advice_of(planar.as_ref());
    assert_eq!(in_words.what, what);
    assert_eq!(in_words.remedy.first, Some(STORED_PLAINLY));
    // Joined, its planes are samples of 8 bits like the gray ones.
    assert_eq!(after_the_words(&in_words.remedy), advice.remedy);
}

/// A page of a gray picture whose samples are those of a `channel`, in its own
/// image of this `size` and one reduced level, half of it, that is all `half`.
fn page((width, height): (u16, u16), channel: u8, half: u8) -> [TiledImage; 2] {
    [
        TiledImage::gray((width, height), |x, y| {
            sample_at(x.into(), y.into(), channel)
        }),
        TiledImage::reduced((width / 2, height / 2), half),
    ]
}

/// The page numbered `number`, and not from zero.
fn paged(file: &[u8], number: u32) -> Result<Box<dyn Master>, CodecError> {
    open_page(
        Cursor::new(file.to_vec()),
        nonzero(number),
        &Engine::default(),
    )
}

/// The number of pages `file` has.
fn pages(file: &[u8]) -> Result<u32, String> {
    count_pages(&mut Cursor::new(file))
        .map(NonZeroU32::get)
        .map_err(|err| err.to_string())
}

/// The gray picture of this `size` that libvips reads in the image numbered
/// `ifd` of a TIFF.
fn image_by_vips(file: &[u8], ifd: usize, size: (u16, u16)) -> Raster {
    decoded_by_vips(size, &format!("in.tif[fail_on=warning,page={ifd}]"), file)
}

#[test]
fn each_page_of_a_tiff_is_a_master_with_its_own_levels() {
    let file = file_of(&vec![page((64, 48), 0, 100), page((96, 160), 1, 200)].into_flattened());
    assert_eq!(pages(&file), Ok(2));
    let first = open_master(
        Cursor::new(file.clone()),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the file opens");
    let [again, second] = [1, 2].map(|number| paged(&file, number).expect("the page opens"));
    for (what, mut master, ifd, own, half) in [
        ("the file", first, 0, (64, 48), 100),
        ("page 1", again, 0, (64, 48), 100),
        ("page 2", second, 2, (96, 160), 200),
    ] {
        let (width, height) = master.dimensions();
        let halved = (width.get() / 2, height.get() / 2);
        let sizes: Vec<_> = master.describe().sizes;
        let listed: Vec<_> = sizes.iter().map(|size| (size.width, size.height)).collect();
        assert_eq!(listed, [halved, (width.get(), height.get())], "{what}");
        let pixels = image_by_vips(&file, ifd, own);
        // The level between is read, so the page's own image is gone back to.
        for _ in 0..2_u8 {
            assert_same(what, &whole(master.as_mut()), &pixels);
            let all = CropRect {
                x: 0,
                y: 0,
                width,
                height,
            };
            let level = master
                .decode_crop(all, (nonzero(halved.0), nonzero(halved.1)))
                .expect("the level decodes");
            assert_eq!((level.width(), level.height()), halved, "{what}");
            assert!(level.data().iter().all(|sample| *sample == half), "{what}");
        }
    }
}

#[test]
fn a_page_there_is_not_is_no_such_page() {
    let two = file_of(&vec![page((64, 48), 0, 100), page((96, 160), 1, 200)].into_flattened());
    let one = file_of(&page((64, 48), 0, 100));
    let png = include_bytes!("../../../../tests/fixtures/rgb_plain.png");
    for (what, file, count, numbers) in [
        ("two pages", two.as_slice(), 2, &[3, 4, u32::MAX][..]),
        // One picture has one identifier, which is the file's.
        ("one page", &one, 1, &[1, 2, 3]),
        ("a PNG", png, 1, &[1, 2]),
    ] {
        assert_eq!(pages(file), Ok(count), "{what}");
        for number in numbers {
            let refusal = paged(file, *number).err().expect("there is no such page");
            assert!(
                matches!(refusal, CodecError::NoSuchPage),
                "{what}, {number}: {refusal}"
            );
            assert_eq!(refusal.to_string(), "the master has no such page");
        }
    }
}

#[test]
fn a_page_that_is_refused_keeps_no_other_from_being_served() {
    let sound = || TiledImage::gray((64, 48), |_, _| 10);
    let unread = || TiledImage {
        compression: CompressionMethod::ZSTD,
        ..sound()
    };
    let at = |file: &[u8], number| {
        paged(file, number)
            .map(|_| ())
            .map_err(|err| err.to_string())
    };
    let refusal = |ifd: usize, input: &str| {
        let build = if cfg!(windows) {
            NEEDS_THE_ALL_BUILD
        } else {
            ""
        };
        Err(format!(
            "unsupported master: IFD {ifd} is compressed with ZSTD, which is not read \u{2014} \
            convert with: vips tiffsave \"in.tif[{input}]\" out.tif --tile --pyramid \
            --compression deflate{build}"
        ))
    };
    let first = file_of(&[unread(), sound()]);
    assert_eq!(at(&first, 1), refusal(0, "fail_on=warning"));
    assert_eq!(at(&first, 2), Ok(()));
    let second = file_of(&[sound(), unread()]);
    assert_eq!(at(&second, 1), Ok(()));
    // The command names the image it is to copy.
    assert_eq!(at(&second, 2), refusal(1, "fail_on=warning,page=1"));
}

#[test]
fn a_refused_pages_commands_copy_that_page() {
    let [first, level] = page((64, 48), 0, 100);
    let [own, _] = page((96, 160), 1, 0);
    // No level of the image before it, by its shape.
    let odd = TiledImage::reduced((48, 16), 200);
    let file = file_of(&[first, level, own, odd]);
    let refusal = paged(&file, 2).err().expect("the page is refused");
    assert!(
        refusal.to_string().starts_with(
            "unsupported master: IFD 3 is marked as a reduced version of the image before it, \
            and is not one; "
        ),
        "{refusal}"
    );
    let pixels = image_by_vips(&file, 2, (96, 160));
    let held = Held::Whole(&pixels);
    remedied("a refused page", &file, &remedy_of(refusal), &held);
}

#[test]
fn the_advice_on_a_page_copies_that_page() {
    let sample = |x: u16, y: u16| sample_at(x.into(), y.into(), 1);
    let file = file_of(&[
        TiledImage::gray((64, 48), |_, _| 10),
        TiledImage::gray((2001, 2000), sample),
    ]);
    let mut master = paged(&file, 2).expect("the page is served");
    let advice = advice_of(master.as_ref());
    let pixels = whole(master.as_mut());
    let held = Held::Whole(&pixels);
    remedied("a large page", &file, &advice.remedy, &held);
}

#[test]
fn a_tile_refused_as_it_is_read_is_told_of_its_own_page() {
    let lone = |file: &[u8]| {
        let mut master = paged(file, 2).expect("no tile is read");
        let (width, height) = master.dimensions();
        let all = CropRect {
            x: 0,
            y: 0,
            width,
            height,
        };
        master
            .decode_crop(all, (width, height))
            .map(|_| ())
            .map_err(|err| err.to_string())
    };
    let file = file_of(&[TiledImage::gray((16, 16), |_, _| 10), of_a_frame(0xCB, 8)]);
    assert_eq!(
        lone(&file),
        Err(refusal_of_tiles(1, "lossless JPEG in arithmetic coding"))
    );
}

/// A TIFF of images of 16×32 pixels: a gray one in a tile that says nothing of
/// itself, or one in a strip of RGB with alpha that says it is in Display P3 and
/// stored a quarter turned.
fn of_plain_and_declared(are_declared: &[bool]) -> Vec<u8> {
    let profile = encoded(&ColorProfile::new_display_p3());
    let mut file = Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut file).expect("the file starts");
    for is_declared in are_declared {
        let channels: &[u8] = if *is_declared { &[0, 1, 2, 3] } else { &[4] };
        let samples: Vec<_> = places((16, 32))
            .flat_map(|(x, y)| {
                channels
                    .iter()
                    .map(move |channel| sample_at(x, y, *channel))
            })
            .collect();
        let mut write = || -> TiffResult<()> {
            let mut directory = encoder.image_directory()?;
            let offset = u32::try_from(directory.write_data(samples.as_slice())?)?;
            directory.write_tag(Tag::ImageWidth, 16_u32)?;
            directory.write_tag(Tag::ImageLength, 32_u32)?;
            let (place, length) = if *is_declared {
                directory.write_tag(Tag::RowsPerStrip, 32_u32)?;
                (Tag::StripOffsets, Tag::StripByteCounts)
            } else {
                directory.write_tag(Tag::TileWidth, 16_u32)?;
                directory.write_tag(Tag::TileLength, 32_u32)?;
                (Tag::TileOffsets, Tag::TileByteCounts)
            };
            directory.write_tag(place, offset)?;
            directory.write_tag(length, u32::try_from(samples.len())?)?;
            let color = if *is_declared { RGB } else { BlackIsZero };
            directory.write_tag(Tag::PhotometricInterpretation, color.to_u16())?;
            directory.write_tag(Tag::SamplesPerPixel, u16::try_from(channels.len())?)?;
            directory.write_tag(Tag::BitsPerSample, vec![8_u16; channels.len()].as_slice())?;
            if *is_declared {
                // Alpha that the colour is not multiplied by.
                directory.write_tag(Tag::ExtraSamples, 2_u16)?;
                directory.write_tag(Tag::Orientation, 6_u16)?;
                directory.write_tag(Tag::IccProfile, profile.as_slice())?;
            }
            directory.finish()
        };
        write().expect("the image encodes");
    }
    file.into_inner()
}

#[test]
fn each_page_is_served_by_what_it_says_of_itself() {
    for order in [[false, true], [true, false]] {
        let file = of_plain_and_declared(&order);
        for (number, is_declared) in (1..).zip(order) {
            let what = format!("page {number}, {order:?}");
            let mut master = paged(&file, number).expect("the page is served");
            let (sides, turned) = if is_declared {
                ((32, 16), Some(6))
            } else {
                ((16, 32), None)
            };
            let (width, height) = master.dimensions();
            assert_eq!((width.get(), height.get()), sides, "{what}");
            assert_eq!(
                master.orientation().map(Orientation::value),
                turned,
                "{what}"
            );
            assert_eq!(master.colour().is_some(), is_declared, "{what}");
            assert_eq!(master.describe().tiles.is_empty(), is_declared, "{what}");
            let alone = served(of_plain_and_declared(&[is_declared]));
            assert_same(&what, &whole(master.as_mut()), &alone);
        }
    }
}

/// A master in memory that fails to read a part of itself.
struct Holed {
    bytes: Cursor<Vec<u8>>,
    hole: Range<u64>,
}

impl Read for Holed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let start = self.bytes.position();
        let read = self.bytes.read(buf)?;
        if start < self.hole.end && self.bytes.position() > self.hole.start {
            return Err(io::Error::other("a part that is not needed was read"));
        }
        Ok(read)
    }
}

impl Seek for Holed {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.bytes.seek(pos)
    }
}

#[test]
fn a_page_is_opened_and_read_without_the_tiles_of_the_one_before() {
    let file = file_of(&[
        TiledImage::gray((64, 48), |_, _| 10),
        TiledImage::gray((32, 32), |_, _| 20),
    ]);
    // The writer puts an image's tiles before its directory, after the eight
    // bytes the file starts with. The first twelve tell the kind of the file.
    let holed = Holed {
        bytes: Cursor::new(file),
        hole: 12..8 + 64 * 48,
    };
    let mut master = open_page(holed, nonzero(2), &Engine::default()).expect("the page opens");
    assert!(
        whole(master.as_mut())
            .data()
            .iter()
            .all(|sample| *sample == 20)
    );
}

#[test]
fn a_chain_that_leads_back_is_corrupt_and_its_first_page_is_served() {
    let ended = file_of(&[
        TiledImage::gray((16, 16), |_, _| 10),
        TiledImage::gray((32, 32), |_, _| 20),
    ]);
    // The place of the first directory is after the four bytes the file starts
    // with. The last one is the end of it, and ends in the place of the next.
    let (_, after) = ended.split_first_chunk::<4>().expect("a signature");
    let first = after.first_chunk::<4>().expect("a place");
    let rest = ended.strip_suffix(&[0; 4]).expect("no directory is next");
    let file = [rest, first].concat();

    let (width, _) = opened(file.clone()).expect("the first page is served");
    assert_eq!(width, nonzero(16));
    let counted = pages(&file).expect_err("the chain has no end");
    assert!(counted.starts_with("corrupt master: "), "{counted}");
    // The search ends at the second page, which makes them several.
    let named = paged(&file, 1).expect("the first page is served by its number");
    assert_eq!(named.dimensions(), (nonzero(16), nonzero(16)));
    for number in [2, 3] {
        let past = paged(&file, number).err().expect("the chain has no end");
        assert!(
            matches!(
                past,
                CodecError::Corrupt {
                    what: _,
                    remedy: None
                }
            ),
            "{number}: {past}"
        );
    }
}

/// The tags of an image, by their numbers.
type Tags = [(u16, &'static [u16])];

/// An image in neither strips nor tiles, as an old-style JPEG may be: tags 513
/// and 514 are its place and its length.
const IN_NEITHER: &Tags = &[
    (256, &[16]),
    (257, &[16]),
    (258, &[8]),
    (259, &[6]),
    (262, &[1]),
    (513, &[8]),
    (514, &[64]),
];

/// An image whose colour is of a number that no kind of colour has.
const OF_NO_COLOUR: &Tags = &[
    (256, &[16]),
    (257, &[16]),
    (258, &[8]),
    (262, &[999]),
    (273, &[8]),
    (279, &[256]),
];

/// An image whose samples are not all as deep.
const OF_UNEQUAL_DEPTHS: &Tags = &[
    (256, &[16]),
    (257, &[16]),
    (258, &[8, 8, 16]),
    (262, &[2]),
    (273, &[8]),
    (277, &[3]),
    (279, &[1024]),
];

#[rstest]
#[case(
    IN_NEITHER,
    "a TIFF whose image is not in strips alone or in tiles alone"
)]
#[case(OF_NO_COLOUR, "unknown photometric interpretation")]
#[case(OF_UNEQUAL_DEPTHS, "inconsistent bits per sample: [8, 8, 16]")]
fn a_page_is_opened_whatever_the_first_image_is(#[case] first: &Tags, #[case] what: &str) {
    let size = (16, 32);
    let samples = places(size).map(|(x, y)| sample_at(x, y, 0)).collect();
    let sound = Strip {
        size,
        data: samples,
        ..Strip::of(BlackIsZero, 8, &[0], &[])
    };
    let file = sound.after(first);
    assert_eq!(pages(&file), Ok(2));
    let mut second = paged(&file, 2).expect("the second page opens");
    assert_same(what, &whole(second.as_mut()), &served(sound.file()));
    let said = format!("unsupported master: {what} \u{2014} {}", told_in_words());
    let own = paged(&file, 1).err().expect("the first page is refused");
    assert_eq!(own.to_string(), said);
    assert_eq!(opened(file.clone()), Err(said));
    let past = paged(&file, 3).err().expect("there is no third page");
    assert!(matches!(past, CodecError::NoSuchPage), "{past}");
}

#[test]
fn a_refusal_of_a_later_page_names_its_own_image() {
    let plain = Strip::varied(BlackIsZero, 8, &[]);
    let file = plain
        .compressed(CompressionMethod::ZSTD, Predictor::None)
        .after(OF_NO_COLOUR);
    let [first, second] =
        [1, 2].map(|number| paged(&file, number).err().expect("the page is refused"));
    assert_eq!(remedy_of(first), told_in_words());
    let said = "unsupported master: IFD 1 is compressed with ZSTD, which is not read ";
    assert!(second.to_string().starts_with(said), "{second}");
    let pixels = served(plain.file());
    let held = Held::Whole(&pixels);
    remedied("a second page", &file, &remedy_of(second), &held);
}

/// Every way a TIFF writes its numbers.
const NOTATIONS: [Notation; 4] = [
    Notation {
        is_little_endian: true,
        is_bigtiff: false,
    },
    Notation {
        is_little_endian: false,
        is_bigtiff: false,
    },
    Notation {
        is_little_endian: true,
        is_bigtiff: true,
    },
    Notation {
        is_little_endian: false,
        is_bigtiff: true,
    },
];

/// The `number` in so many bytes, as a TIFF of this `notation` has it.
fn number_in(notation: Notation, number: u64, width: usize) -> Vec<u8> {
    if notation.is_little_endian {
        number.to_le_bytes().into_iter().take(width).collect()
    } else {
        let skipped = 8_usize.saturating_sub(width);
        number.to_be_bytes().into_iter().skip(skipped).collect()
    }
}

/// The header of a TIFF of this `notation`, whose first directory is at `first`.
fn header(notation: Notation, first: u64) -> Vec<u8> {
    let number = |value, width| number_in(notation, value, width);
    let order = if notation.is_little_endian {
        b"II"
    } else {
        b"MM"
    };
    if notation.is_bigtiff {
        let after = [number(43, 2), number(8, 2), number(0, 2), number(first, 8)];
        [order.to_vec(), after.concat()].concat()
    } else {
        [order.to_vec(), number(42, 2), number(first, 4)].concat()
    }
}

/// An entry of a directory: its tag, its type, its count, and its value as it is
/// written.
type Entry = (u64, u64, u64, Vec<u8>);

/// The entry that says what kind of image one is.
fn of_kind(notation: Notation, kind: u64) -> Entry {
    (254, 4, 1, number_in(notation, kind, 4))
}

/// A directory of these `entries`, and the place of the `next`.
fn directory(notation: Notation, entries: &[Entry], next: u64) -> Vec<u8> {
    let (count, place) = if notation.is_bigtiff { (8, 8) } else { (2, 4) };
    let number = |value, width| number_in(notation, value, width);
    let length = u64::try_from(entries.len()).expect("they are few");
    let mut bytes = number(length, count);
    for (tag, kind, values, value) in entries {
        bytes.extend([number(*tag, 2), number(*kind, 2), number(*values, place)].concat());
        bytes.extend(value.iter().copied().chain(iter::repeat(0)).take(place));
    }
    bytes.extend(number(next, place));
    bytes
}

/// Where a directory is that lies right after the header.
fn after_the_header(notation: Notation) -> u64 {
    if notation.is_bigtiff { 16 } else { 8 }
}

/// A TIFF whose chain has a directory with these `entries` after its first.
fn with_a_second(notation: Notation, entries: &[Entry]) -> Vec<u8> {
    let place = after_the_header(notation);
    let length = directory(notation, &[], 0).len();
    let second = place.saturating_add(length.try_into().expect("it is short"));
    [
        header(notation, place),
        directory(notation, &[], second),
        directory(notation, entries, 0),
    ]
    .concat()
}

/// Each directory that the chain of `file` leads to.
fn links(file: &[u8]) -> Result<Vec<Link>, String> {
    let mut bytes = Cursor::new(file);
    Chain::of(&mut bytes)
        .and_then(|mut chain| iter::from_fn(|| chain.next_link(&mut bytes).transpose()).collect())
        .map_err(|err| err.to_string())
}

/// Whether each directory of `file` is a reduced version of the one before.
fn marks(file: &[u8]) -> Result<Vec<bool>, String> {
    links(file).map(|found| found.iter().map(|link| link.is_reduced).collect())
}

#[test]
fn the_pages_of_a_tiff_are_found_by_its_directories() {
    for notation in NOTATIONS {
        // The first begins a page whatever it is said to be, bit 1 alone marks
        // one of several pages, and the last says nothing of itself.
        let kinds = [Some(1), Some(1), Some(2), Some(3), Some(1), None];
        let entries = kinds.map(|kind| {
            let width = (256, 3, 1, number_in(notation, 16, 2));
            let said = kind.map(|number| of_kind(notation, number));
            said.into_iter().chain([width]).collect::<Vec<_>>()
        });
        // The first lies last in the file.
        let start = after_the_header(notation);
        let lengths = entries
            .each_ref()
            .map(|held| u64::try_from(directory(notation, held, 0).len()).expect("it is short"));
        let places: [u64; 6] = array::from_fn(|index| {
            let after = lengths.iter().skip(index).skip(1);
            start.saturating_add(after.sum())
        });
        let [first, ..] = places;
        let chained = |last: u64| {
            let nexts = places.iter().copied().skip(1).chain([last]);
            let mut parts: Vec<_> = entries
                .iter()
                .zip(nexts)
                .map(|(held, next)| directory(notation, held, next))
                .collect();
            parts.push(header(notation, first));
            parts.reverse();
            parts.concat()
        };
        let sound = chained(0);
        let marked = [false, true, false, true, true, false];
        let expected: Vec<_> = places
            .iter()
            .zip(marked)
            .enumerate()
            .map(|(ifd, (place, is_reduced))| Link {
                place: NonZeroU64::new(*place).expect("it is after the header"),
                ifd,
                is_reduced,
            })
            .collect();
        assert_eq!(links(&sound), Ok(expected), "{notation:?}");
        assert_eq!(pages(&sound), Ok(3), "{notation:?}");
        for place in places {
            assert_eq!(
                pages(&chained(place)),
                Err(
                    "corrupt master: format error: file contained a cycle in the list of IFDs"
                        .to_owned()
                ),
                "{notation:?}, {place}"
            );
        }
    }
}

#[test]
fn a_mark_is_read_as_the_number_it_is_stored_as() {
    let no_number = || Err("format error: tag has invalid type".to_owned());
    let (page, level) = (Ok(vec![false, false]), Ok(vec![false, true]));
    for notation in NOTATIONS {
        for (what, kind, width, values, expected) in [
            ("BYTE", 1, 1, 1, level.clone()),
            ("ASCII", 2, 1, 1, no_number()),
            ("SHORT", 3, 2, 1, level.clone()),
            ("two of SHORT", 3, 2, 2, no_number()),
            ("none of SHORT", 3, 2, 0, no_number()),
            ("LONG", 4, 4, 1, level.clone()),
            ("UNDEFINED", 7, 1, 1, level.clone()),
            ("FLOAT", 11, 4, 1, no_number()),
            ("IFD", 13, 4, 1, level.clone()),
            ("LONG8", 16, 8, 1, level.clone()),
            ("IFD8", 18, 8, 1, level.clone()),
            // A reader skips an entry of a type it does not know.
            ("no type", 99, 4, 1, page.clone()),
        ] {
            let number = number_in(notation, 1, width);
            if notation.is_bigtiff || width <= 4 {
                let file = with_a_second(notation, &[(254, kind, values, number)]);
                assert_eq!(marks(&file), expected, "{what}, {notation:?}");
                continue;
            }
            // The entry holds the place of a value that is wider than it: here
            // the end of the file, where the value is and then is not.
            let marked = |place| {
                let entry = (254, kind, values, number_in(notation, place, 4));
                with_a_second(notation, &[entry])
            };
            let end = marked(0).len().try_into().expect("it is short");
            let short = marked(end);
            let past = Err("failed to fill whole buffer".to_owned());
            assert_eq!(marks(&short), past, "{what}, {notation:?}");
            let file = [short, number].concat();
            assert_eq!(marks(&file), expected, "{what}, {notation:?}");
        }
        // Tag 255 is another one, and an entry may come after the mark.
        let other = (255, 4, 1, number_in(notation, 1, 4));
        for (kind, expected) in [(0, &page), (1, &level)] {
            let file = with_a_second(notation, &[of_kind(notation, kind), other.clone()]);
            assert_eq!(marks(&file), *expected, "{kind}, {notation:?}");
        }
    }
}

#[test]
fn a_tiff_whose_directories_are_not_there_is_corrupt() {
    for notation in NOTATIONS {
        let start = after_the_header(notation);
        let sound = with_a_second(notation, &[]);
        let short = sound.split_last().expect("it has bytes").1.to_vec();
        // As many entries as can be said, and nothing after them.
        let count = if notation.is_bigtiff { 8 } else { 2 };
        let endless = [header(notation, start), vec![0xFF; count]].concat();
        for (file, why) in [
            (
                header(notation, 0),
                "format error: image file directory not found",
            ),
            (header(notation, start), "failed to fill whole buffer"),
            (short, "failed to fill whole buffer"),
            (endless, "failed to fill whole buffer"),
        ] {
            let said = format!("corrupt master: {why}");
            assert_eq!(pages(&file), Err(said.clone()), "{notation:?}");
            if why.ends_with("not found") {
                assert_eq!(opened(file), Err(said), "{notation:?}");
            }
        }
        if notation.is_bigtiff {
            // How long a place is, and then what is always zero.
            for (at, wrong) in [(4_usize, 4), (6, 1)] {
                let mut file = sound.clone();
                file.splice(at..at.saturating_add(2), number_in(notation, wrong, 2));
                let said = "corrupt master: format error: TIFF signature not found".to_owned();
                assert_eq!(pages(&file), Err(said), "{notation:?}, {at}");
            }
        }
    }
}

#[test]
fn a_reader_at_a_page_answers_the_header_alone() {
    let place = NonZeroU64::new(0x0102_0304_0506_0708).expect("not zero");
    for (notation, own) in NOTATIONS.into_iter().zip([
        &[8, 7, 6, 5][..],
        &[5, 6, 7, 8],
        &[8, 7, 6, 5, 4, 3, 2, 1],
        &[1, 2, 3, 4, 5, 6, 7, 8],
    ]) {
        let after: Vec<u8> = (100..=140).collect();
        let source = [header(notation, 20), after].concat();
        let mut expected = source.clone();
        // The place is as long as what comes before it.
        expected.splice(own.len()..own.len().saturating_mul(2), own.iter().copied());
        let chain = Chain::of(&mut Cursor::new(&source)).expect("the header is sound");
        // It starts at the start, wherever the source is.
        let mut moved = Cursor::new(source);
        moved.set_position(20);
        let mut reader = AtPage {
            file: moved,
            position: 0,
            header: chain.header_at(place),
        };
        let mut at_once = Vec::new();
        reader.read_to_end(&mut at_once).expect("it is in memory");
        assert_eq!(at_once, expected, "{notation:?}");
        for start in 0..expected.len() {
            let from = u64::try_from(start).expect("it is short");
            let sought = reader.seek(SeekFrom::Start(from)).expect("it is in memory");
            assert_eq!(sought, from);
            let mut pieces = Vec::new();
            let mut piece = [0];
            while reader.read(&mut piece).expect("it is in memory") == 1 {
                pieces.extend(piece);
            }
            assert_eq!(
                Some(pieces.as_slice()),
                expected.get(start..),
                "{notation:?}"
            );
        }
    }
}

/// The layout a master states is that of what it decodes to.
#[test]
fn a_master_states_the_layout_it_decodes_to() {
    let fixtures: [(&str, &[u8], Layout); 15] = [
        ("TIFF", PYRAMID, Layout::Rgb8),
        (
            "gray TIFF",
            include_bytes!("../../../../tests/fixtures/layout_gray16.tif"),
            Layout::Gray8,
        ),
        (
            "PNG",
            include_bytes!("../../../../tests/fixtures/rgb_plain.png"),
            Layout::Rgb8,
        ),
        (
            "PNG with a palette",
            include_bytes!("../../../../tests/fixtures/layout_palette.png"),
            Layout::Rgb8,
        ),
        (
            "gray PNG",
            include_bytes!("../../../../tests/fixtures/layout_gray_twin.png"),
            Layout::Gray8,
        ),
        (
            "gray PNG with alpha",
            include_bytes!("../../../../tests/fixtures/layout_gray_alpha.png"),
            Layout::Gray8,
        ),
        (
            "JPEG",
            include_bytes!("../../../../tests/fixtures/rgb_plain.jpg"),
            Layout::Rgb8,
        ),
        (
            "gray JPEG",
            include_bytes!("../../../../tests/fixtures/gray_plain.jpg"),
            Layout::Gray8,
        ),
        (
            "JP2",
            include_bytes!("../../../../tests/fixtures/rgb_exact.jp2"),
            Layout::Rgb8,
        ),
        (
            "gray JP2",
            include_bytes!("../../../../tests/fixtures/jp2_gray.jp2"),
            Layout::Gray8,
        ),
        (
            "GIF",
            include_bytes!("../../../../tests/fixtures/rgb_plain.gif"),
            Layout::Rgb8,
        ),
        (
            "WebP",
            include_bytes!("../../../../tests/fixtures/rgb_plain.webp"),
            Layout::Rgb8,
        ),
        (
            "BMP",
            include_bytes!("../../../../tests/fixtures/rgb_plain.bmp"),
            Layout::Rgb8,
        ),
        (
            "PPM",
            include_bytes!("../../../../tests/fixtures/rgb_plain.ppm"),
            Layout::Rgb8,
        ),
        (
            "PGM",
            include_bytes!("../../../../tests/fixtures/gray_libjpeg.pgm"),
            Layout::Gray8,
        ),
    ];
    for (what, file, layout) in fixtures {
        let mut master = open_master(
            Cursor::new(file),
            DEFAULT_MAX_DECODE_PIXELS,
            &Engine::default(),
        )
        .expect("the fixture opens");
        assert_eq!(master.layout(), layout, "{what}");
        assert_eq!(whole(master.as_mut()).layout(), layout, "{what}");
    }
}

#[test]
fn a_chunk_of_a_depth_opening_refuses_is_corrupt() {
    let tiff =
        TiffPyramid::open(Cursor::new(PYRAMID), &Engine::default()).expect("the pyramid opens");
    let tiling = tiff.tilings.first().expect("there is an image");
    let part = CopyRect {
        src_x: 0,
        src_y: 0,
        width: 1,
        height: 1,
    };
    assert_eq!(
        samples_of(DecodingResult::U32(vec![1]), tiling, part).map_err(|err| err.to_string()),
        Err("corrupt master: samples are not of the depth their image was opened with".to_owned())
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
        assert_eq!(
            rgb_from_ycbcr(Samples::Eight(ycbcr.to_vec())),
            Samples::Eight(rgb.to_vec()),
            "{ycbcr:?}"
        );
    }
}

/// A master in memory that notes the bytes asked for by each read, and fails
/// to read past `sound`.
struct Noted {
    bytes: Cursor<&'static [u8]>,
    sound: u64,
    reads: mpsc::Sender<usize>,
}

impl Read for Noted {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reads.send(buf.len()).map_err(io::Error::other)?;
        let read = self.bytes.read(buf)?;
        if self.bytes.position() > self.sound {
            return Err(io::Error::other("the disk is gone"));
        }
        Ok(read)
    }
}

impl Seek for Noted {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.bytes.seek(pos)
    }
}

/// How `file` opens, where reading past `sound` fails, and the bytes asked
/// for by each read.
fn opened_noting(file: &'static [u8], sound: u64) -> (Result<(), String>, Vec<usize>) {
    let (reads, noted) = mpsc::channel();
    let master = Noted {
        bytes: Cursor::new(file),
        sound,
        reads,
    };
    let opened = open_master(master, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .map(|_| ())
        .map_err(|err| err.to_string());
    (opened, noted.iter().collect())
}

#[test]
fn a_master_that_is_not_a_tiff_is_read_in_one_read() {
    for file in [
        &include_bytes!("../../../../tests/fixtures/jp2_lossy.jp2")[..],
        include_bytes!("../../../../tests/fixtures/rgb_plain.png"),
    ] {
        assert_eq!(
            opened_noting(file, u64::MAX),
            (Ok(()), vec![12, file.len()])
        );
        assert_eq!(
            opened_noting(file, 12).0,
            Err("corrupt master: cannot read master: the disk is gone".to_owned())
        );
    }
}

#[test]
fn a_file_of_no_supported_kind_is_read_no_further_than_its_header() {
    let (opened, reads) = opened_noting(b"a text file, and more of it", 12);
    assert!(
        opened.is_err_and(|err| err.starts_with("unsupported master: unrecognized master format"))
    );
    assert_eq!(reads, [12]);
}

/// A master that says it is longer than any memory.
struct Overstated(Cursor<&'static [u8]>);

impl Read for Overstated {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Seek for Overstated {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        if pos == SeekFrom::End(0) {
            return Ok(1 << 62_u32);
        }
        self.0.seek(pos)
    }
}

#[test]
fn a_length_there_is_no_memory_for_is_an_error() {
    let png = include_bytes!("../../../../tests/fixtures/rgb_plain.png");
    let refused = open_master(
        Overstated(Cursor::new(png)),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .map(|_| ())
    .map_err(|err| err.to_string());
    assert_eq!(
        refused,
        Err(
            "corrupt master: cannot read master: memory allocation failed because the memory \
            allocator returned an error"
                .to_owned()
        )
    );
}

/// Width and height of the pictures of the kinds below: a BMP ends each row of
/// an odd number of pixels in padding.
pub(super) const ODD: (u16, u16) = (257, 256);

/// One pixel more than the `zune` decoders take a side to have by themselves.
pub(super) const LONG_SIDE: u16 = 0x4001;

/// The samples of a picture of the size [`ODD`], so many `channels` to a pixel.
pub(super) fn odd_samples(channels: u8) -> Vec<u8> {
    places(ODD)
        .flat_map(|(x, y)| (1..=channels).map(move |channel| sample_at(x, y, channel)))
        .collect()
}

/// A binary PGM, or a PPM where there are three samples to a pixel, of this
/// `size` and these `samples`, the largest of which may be `most`.
pub(super) fn pnm((width, height): (u16, u16), most: u16, samples: &[u16]) -> Vec<u8> {
    let pixels = usize::from(width).saturating_mul(height.into());
    let kind = if samples.len() == pixels { "P5" } else { "P6" };
    let mut file = format!("{kind}\n{width} {height}\n{most}\n").into_bytes();
    for sample in samples {
        let [upper, lower] = sample.to_be_bytes();
        if most > 255 {
            file.push(upper);
        }
        file.push(lower);
    }
    file
}

/// [`pnm`] of samples of 8 bits.
pub(super) fn pnm_of_bytes(size: (u16, u16), samples: &[u8]) -> Vec<u8> {
    let whole: Vec<_> = samples.iter().copied().map(u16::from).collect();
    pnm(size, 255, &whole)
}

/// The picture of this `size` that `vips` reads of `file` once it has taken
/// these `steps`, the last of which writes `made`. Its name for the file is
/// `input`, which may end in options.
fn after_steps(
    size: (u16, u16),
    (input, file): (&str, &[u8]),
    mut steps: Vec<Step>,
    made: &str,
) -> Raster {
    let (name, _) = input.split_once('[').unwrap_or((input, ""));
    steps.push(Step::program("vips", &["rawsave", made, "whole.raw"]));
    raster(
        size,
        run((name, file), &steps, "whole.raw").expect("vips reads it"),
    )
}

/// The picture of this `size` that `vips` reads of `file`, which has no alpha
/// to it. Its name for the file is `input`, which may end in options.
pub(super) fn decoded_by_vips(size: (u16, u16), input: &str, file: &[u8]) -> Raster {
    after_steps(size, (input, file), Vec::new(), input)
}

/// The same of a `file` with alpha: over white, each sample rounded to the
/// nearest.
pub(super) fn flattened_by_vips(size: (u16, u16), input: &str, file: &[u8]) -> Raster {
    let steps = vec![
        Step::program("vips", &["cast", input, "double.v", "double"]),
        Step::program(
            "vips",
            &["flatten", "double.v", "flat.v", "--background", "255"],
        ),
        Step::program("vips", &["round", "flat.v", "round.v", "rint"]),
        Step::program("vips", &["cast", "round.v", "whole.v", "uchar"]),
    ];
    after_steps(size, (input, file), steps, "whole.v")
}

/// The `vips` operation `saves`, its name and its options, from the file `input`
/// to the file `output`.
pub(super) fn saving(saves: &[&str], input: &str, output: &str) -> Step {
    Step::program("vips", &[saves, &[input, output]].concat())
}

/// The file `output` that the `vips` operation `saves` makes of a picture of
/// this `size`, whose samples are `samples`.
pub(super) fn saved_as(size: (u16, u16), samples: &[u8], saves: &[&str], output: &str) -> Vec<u8> {
    let step = saving(saves, "in.ppm", output);
    run(("in.ppm", &pnm_of_bytes(size, samples)), &[step], output).expect("vips saves it")
}

/// The file `output` that the `vips` operation `saves` makes of a picture of
/// the size [`ODD`] whose alpha is the number of its row.
pub(super) fn saved_with_alpha(saves: &[&str], output: &str) -> Vec<u8> {
    let (width, height) = (ODD.0.to_string(), ODD.1.to_string());
    let samples: Vec<_> = places(ODD)
        .flat_map(|(x, y)| {
            let [alpha, ..] = y.to_le_bytes();
            [
                sample_at(x, y, 1),
                sample_at(x, y, 2),
                sample_at(x, y, 3),
                alpha,
            ]
        })
        .collect();
    let steps = [
        Step::program(
            "vips",
            &["rawload", "in.raw", "loaded.v", &width, &height, "4"],
        ),
        Step::program(
            "vips",
            &["copy", "loaded.v", "rgba.v", "--interpretation", "srgb"],
        ),
        saving(saves, "rgba.v", output),
    ];
    run(("in.raw", &samples), &steps, output).expect("vips saves it")
}

#[rstest]
#[case::webp(&["webpsave", "--lossless"], "out.webp", 3)]
#[case::bmp(&["magicksave", "--format", "bmp"], "out.bmp", 3)]
#[case::ppm(&["ppmsave"], "out.ppm", 3)]
#[case::pgm(&["ppmsave"], "out.pgm", 1)]
fn a_master_of_a_kind_without_loss_is_its_picture(
    #[case] saves: &[&str],
    #[case] output: &str,
    #[case] channels: u8,
) {
    let samples = odd_samples(channels);
    let file = saved_as(ODD, &samples, saves, output);
    assert_same(output, &served(file), &raster(ODD, samples));
}

/// A GIF loses colours as it is made, and WebP may lose more.
#[rstest]
#[case::gif(&["gifsave"], "out.gif")]
#[case::interlaced_gif(&["gifsave", "--interlace"], "out.gif")]
#[case::webp(&["webpsave"], "out.webp")]
#[case::coarse_webp(&["webpsave", "--Q", "10"], "out.webp")]
fn a_master_of_a_kind_with_loss_is_what_vips_reads(#[case] saves: &[&str], #[case] output: &str) {
    let file = saved_as(ODD, &odd_samples(3), saves, output);
    let pixels = decoded_by_vips(ODD, output, &file);
    assert_same(&saves.join(" "), &served(file), &pixels);
}

#[rstest]
fn a_deep_pnm_is_the_high_byte_of_each_sample(#[values(1, 3)] channels: u8) {
    let samples: Vec<_> = odd_samples(channels)
        .into_iter()
        .zip(odd_samples(channels).into_iter().rev())
        .map(<[u8; 2]>::from)
        .map(u16::from_be_bytes)
        .collect();
    let pixels = samples.iter().copied().map(high).collect();
    let file = pnm(ODD, u16::MAX, &samples);
    assert_same("16 bits", &served(file), &raster(ODD, pixels));
}

/// The largest sample a PNM may hold is its white, whatever that is.
#[test]
fn a_pnm_is_served_on_the_scale_it_states() {
    for (most, samples, pixels) in [
        (1, [0, 1, 1, 0], [0, 255, 255, 0]),
        (100, [0, 50, 99, 100], [0, 128, 252, 255]),
        (1023, [0, 512, 1022, 1023], [0, 128, 255, 255]),
    ] {
        assert_eq!(
            served(pnm((2, 2), most, &samples)),
            raster((2, 2), pixels.to_vec()),
            "{most}"
        );
    }
}

#[rstest]
#[case::gif(&["gifsave"], "out.gif", flattened_by_vips)]
#[case::webp(&["webpsave", "--lossless"], "out.webp", decoded_by_vips)]
fn the_first_frame_of_an_animation_is_the_picture(
    #[case] saves: &[&str],
    #[case] output: &str,
    #[case] read: fn((u16, u16), &str, &[u8]) -> Raster,
) {
    let first = odd_samples(3);
    let second = first.iter().map(|sample| !sample);
    let both: Vec<_> = first.iter().copied().chain(second).collect();
    let height = ODD.1.to_string();
    let saves_pages = [saves, &["--page-height", &height]].concat();
    let file = saved_as((ODD.0, 512), &both, &saves_pages, output);
    let [shown, next] = ["0", "1"].map(|page| read(ODD, &format!("{output}[page={page}]"), &file));
    assert_ne!(shown, next, "there are two frames, and they differ");
    assert_same(output, &served(file), &shown);
}

#[rstest]
#[case::gif(&["gifsave"], "out.gif")]
#[case::webp(&["webpsave", "--lossless"], "out.webp")]
#[case::lossy_webp(&["webpsave"], "out.webp")]
fn a_transparent_pixel_is_laid_over_white(#[case] saves: &[&str], #[case] output: &str) {
    let file = saved_with_alpha(saves, output);
    let pixels = flattened_by_vips(ODD, output, &file);
    assert_same(&saves.join(" "), &served(file), &pixels);
}

/// A GIF whose screen is 8×6 pixels, of a frame of 4×3 at `left`, `top`. The
/// colour of index 0 is transparent.
fn gif_of_a_part((left, top): (u16, u16)) -> Vec<u8> {
    let mut file = Vec::new();
    let mut encoder = gif::Encoder::new(&mut file, 8, 6, &[]).expect("the header is written");
    let frame = gif::Frame {
        left,
        top,
        width: 4,
        height: 3,
        transparent: Some(0),
        palette: Some(vec![9, 9, 9, 10, 20, 30, 40, 50, 60, 70, 80, 90]),
        buffer: vec![1, 2, 3, 0, 2, 3, 1, 2, 3, 1, 2, 3].into(),
        ..gif::Frame::default()
    };
    encoder.write_frame(&frame).expect("the frame is written");
    drop(encoder);
    file
}

#[rstest]
fn the_frame_of_a_gif_lies_on_its_white_screen(
    #[values((0, 0), (3, 2), (6, 4), (5, 0), (0, 5), (8, 6), (9, 7))] (left, top): (u16, u16),
) {
    let colours = [
        [[10, 20, 30], [40, 50, 60], [70, 80, 90], [255, 255, 255]],
        [[40, 50, 60], [70, 80, 90], [10, 20, 30], [40, 50, 60]],
        [[70, 80, 90], [10, 20, 30], [40, 50, 60], [70, 80, 90]],
    ];
    let samples = places((8, 6))
        .flat_map(|(x, y)| {
            let within = |at: u32, first: u16| at.checked_sub(first.into())?.to_usize();
            within(y, top)
                .and_then(|row| colours.get(row))
                .zip(within(x, left))
                .and_then(|(row, column)| row.get(column))
                .copied()
                .unwrap_or([255; 3])
        })
        .collect();
    assert_eq!(served(gif_of_a_part((left, top))), raster((8, 6), samples));
}

/// A chunk of a WebP: its name, its length and what it holds.
pub(super) fn webp_chunk(name: [u8; 4], content: &[u8]) -> Vec<u8> {
    let length = u32::try_from(content.len()).expect("it is short");
    let padding = content.get(..content.len() % 2).unwrap_or_default();
    [&name, length.to_le_bytes().as_slice(), content, padding].concat()
}

/// A WebP of these `chunks`.
pub(super) fn webp(chunks: &[Vec<u8>]) -> Vec<u8> {
    webp_chunk(*b"RIFF", &[b"WEBP", chunks.concat().as_slice()].concat())
}

/// What a WebP says of itself before its other chunks: these `flags`, and that
/// it is `width` × `height` pixels.
pub(super) fn webp_canvas(flags: u8, size: (u32, u32)) -> Vec<u8> {
    let [across, down] = <[u32; 2]>::from(size).map(|side| side.wrapping_sub(1).to_le_bytes());
    let sides = [across, down].map(|[low, middle, high, _]| [low, middle, high]);
    webp_chunk(
        *b"VP8X",
        &[&[flags, 0, 0, 0], sides.as_flattened()].concat(),
    )
}

/// An animated WebP of 8×6 pixels, whose one frame is 4×2 pixels of 10, 20, 30
/// at 2, 2, and which says that it has alpha or that it has none.
pub(super) fn webp_of_a_part(has_alpha: bool) -> Vec<u8> {
    let mut still = Vec::new();
    image_webp::WebPEncoder::new(&mut still)
        .encode(&[10, 20, 30].repeat(8), 4, 2, image_webp::ColorType::Rgb8)
        .expect("the frame encodes");
    let pixels = still.get(12..).expect("a chunk follows the signature");
    // Its corner by halves, its sides less one, and how long it is shown.
    let place = [1, 0, 0, 1, 0, 0, 3, 0, 0, 1, 0, 0, 100, 0, 0, 0];
    webp(&[
        webp_canvas(if has_alpha { 0x12 } else { 0x02 }, (8, 6)),
        webp_chunk(*b"ANIM", &[0; 6]),
        webp_chunk(*b"ANMF", &[&place, pixels].concat()),
    ])
}

/// A profile and an orientation change what is served, and no stored sample.
#[rstest]
#[case::of_colours(image_webp::ColorType::Rgb8, 0, &[1, 2, 3, 250, 0, 9])]
#[case::with_alpha(image_webp::ColorType::Rgba8, 0x10, &[1, 2, 3, 0, 250, 0, 9, 128])]
fn the_stored_samples_of_a_webp(
    #[case] color: image_webp::ColorType,
    #[case] alpha: u8,
    #[case] samples: &[u8],
) {
    let mut plain = Vec::new();
    image_webp::WebPEncoder::new(&mut plain)
        .encode(samples, 2, 1, color)
        .expect("the picture encodes");
    let pixels = plain.get(12..).expect("a chunk follows the signature");
    let stated = webp(&[
        webp_canvas(0x28 | alpha, (2, 1)),
        webp_chunk(*b"ICCP", &encoded(&ColorProfile::new_display_p3())),
        pixels.to_vec(),
        webp_chunk(*b"EXIF", &exif_of(6)),
    ]);
    for file in [plain, stated] {
        let stored = simple::stored_samples_of_a_webp(&file).expect("it decodes");
        assert_eq!(stored, samples);
    }
}

#[rstest]
fn what_the_frame_of_a_webp_leaves_bare_is_white(#[values(false, true)] has_alpha: bool) {
    let file = webp_of_a_part(has_alpha);
    let samples: Vec<_> = places((8, 6))
        .flat_map(|(x, y)| {
            if (2..6).contains(&x) && (2..4).contains(&y) {
                [10, 20, 30]
            } else {
                [255; 3]
            }
        })
        .collect();
    let pixels = raster((8, 6), samples);
    assert_eq!(flattened_by_vips((8, 6), "in.webp", &file), pixels);
    assert_eq!(served(file), pixels);
}

/// The whole picture of `file`.
///
/// # Errors
///
/// It does not open, or does not decode.
pub(super) fn attempted(file: &[u8]) -> Result<Raster, CodecError> {
    let mut master = open_master(
        Cursor::new(file.to_vec()),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )?;
    let (width, height) = master.dimensions();
    let all = CropRect {
        x: 0,
        y: 0,
        width,
        height,
    };
    master.decode_crop(all, (width, height))
}

#[rstest]
#[case::gif(&["gifsave"], "out.gif")]
#[case::webp(&["webpsave"], "out.webp")]
#[case::lossless_webp(&["webpsave", "--lossless"], "out.webp")]
#[case::bmp(&["magicksave", "--format", "bmp"], "out.bmp")]
#[case::ppm(&["ppmsave"], "out.ppm")]
fn a_master_cut_short_is_an_error_and_never_a_picture(
    #[case] saves: &[&str],
    #[case] output: &str,
) {
    let file = saved_as(ODD, &odd_samples(3), saves, output);
    attempted(&file).expect("it is sound whole");
    for parts in 0..16 {
        let kept = file.len().saturating_mul(parts) / 16;
        let cut = file.get(..kept).expect("it is shorter");
        assert!(attempted(cut).is_err(), "{kept} of {} bytes", file.len());
    }
}

/// Each differs from a signature in what follows its first letters.
#[test]
fn a_file_that_starts_almost_as_a_master_does_is_unrecognized() {
    for file in [
        b"GIF88a, and more".as_slice(),
        b"GIF89b, and more",
        b"RIFF\0\0\0\0WAVE",
        b"RIFX\0\0\0\0WEBP",
        b"BN and more bytes",
        b"P4 8 8 and more",
        b"P7 8 8 and more",
        b"\xFF\xD9\xFF\xE0 and",
        b"\x89PNF and more",
    ] {
        let refusal = opened(file.to_vec()).expect_err("it is no master");
        assert!(refusal.contains("unrecognized"), "{refusal}");
    }
}

/// `tiff`, a little-endian one that is not a `BigTIFF`, whose first image
/// states the `value` of a `tag` it did not have. Its directory is written again
/// at the end of the file, with that entry in its place.
fn with_a_tag(tiff: &[u8], tag: Tag, value: u16) -> Vec<u8> {
    let (signature, after) = tiff.split_first_chunk::<4>().expect("a signature");
    assert_eq!(signature, b"II*\0");
    let (place, _) = after.split_first_chunk().expect("the directory's place");
    let first = u32::from_le_bytes(*place).to_usize().expect("it fits");
    let directory = tiff.get(first..).expect("it is in the file");
    let (count, listed) = directory.split_first_chunk().expect("a count");
    let length = usize::from(u16::from_le_bytes(*count)).wrapping_mul(12);
    let (held, end) = listed.split_at(length);
    let (next, _) = end.split_first_chunk::<4>().expect("the next one's place");
    let [[name, of_name], [low, high]] = [tag.to_u16(), value].map(u16::to_le_bytes);
    let mut entries = held.as_chunks::<12>().0.to_vec();
    // One number of 16 bits.
    entries.push([name, of_name, 3, 0, 1, 0, 0, 0, low, high, 0, 0]);
    entries.sort_unstable_by_key(|&[tag_low, tag_high, ..]| [tag_high, tag_low]);
    let mut file = tiff.to_vec();
    // A directory starts at an even place.
    file.resize(file.len().next_multiple_of(2), 0);
    let start = u32::try_from(file.len()).expect("the file is small");
    let entries_now = u16::try_from(entries.len()).expect("there are few");
    file.splice(4..8, start.to_le_bytes());
    file.extend(entries_now.to_le_bytes());
    file.extend(entries.into_flattened());
    file.extend(next);
    file
}

/// `tiff`, as [`with_a_tag`] has it, stating the `orientation`.
pub(crate) fn stating(tiff: &[u8], orientation: u16) -> Vec<u8> {
    with_a_tag(tiff, Tag::Orientation, orientation)
}

/// A gray TIFF of 50×35 pixels in 16 px tiles, no two rows or columns of which
/// are alike, that states the `orientation`.
fn turned_tiff(orientation: u16) -> Vec<u8> {
    let image = TiledImage::gray((50, 35), |x, y| sample_at(x.into(), y.into(), 0));
    stating(&file_of(&[image]), orientation)
}

/// An EXIF block that states the `orientation` and nothing else.
pub(super) fn exif_of(orientation: u16) -> Vec<u8> {
    // A TIFF whose one directory is empty.
    stating(b"II*\0\x08\0\0\0\0\0\0\0\0\0", orientation)
}

/// The picture of [`turned_tiff`] as a PNG that has this EXIF block.
pub(super) fn png_with(exif: Vec<u8>) -> Vec<u8> {
    let picture = served(turned_tiff(1));
    let mut info = png::Info::with_size(picture.width(), picture.height());
    info.exif_metadata = Some(exif.into());
    png_of(info, picture.data())
}

/// A PNG of these `stored` bytes, of the size, the colour and the depth that
/// `info` has.
fn png_of(info: png::Info<'_>, stored: &[u8]) -> Vec<u8> {
    let mut file = Vec::new();
    png::Encoder::with_info(&mut file, info)
        .and_then(png::Encoder::write_header)
        .and_then(|mut writer| writer.write_image_data(stored))
        .expect("the picture encodes");
    file
}

/// Each picture is one row, and `stored` holds its samples as the file does.
#[rstest]
#[case::of_1_bit(png::ColorType::Grayscale, 1, 3, &[0b1010_0000], &[255, 0, 255])]
#[case::of_2_bits(png::ColorType::Grayscale, 2, 4, &[0b0001_1011], &[0, 85, 170, 255])]
#[case::of_4_bits(png::ColorType::Grayscale, 4, 2, &[0x1F], &[17, 255])]
#[case::of_8_bits(png::ColorType::Rgb, 8, 1, &[1, 2, 3], &[1, 2, 3])]
#[case::of_16_bits(png::ColorType::Grayscale, 16, 2, &[1, 2, 3, 4], &[1, 2, 3, 4])]
#[case::with_alpha(png::ColorType::GrayscaleAlpha, 8, 1, &[9, 4], &[9, 4])]
#[case::with_deep_alpha(png::ColorType::GrayscaleAlpha, 16, 1, &[9, 8, 4, 3], &[9, 8, 4, 3])]
#[case::of_a_palette(png::ColorType::Indexed, 2, 2, &[0b0100_0000], &[4, 5, 6, 1, 2, 3])]
fn the_stored_samples_of_a_png(
    #[case] color: png::ColorType,
    #[case] bits: u8,
    #[case] width: u32,
    #[case] stored: &[u8],
    #[case] expected: &[u8],
    #[values(None, Some(45_455), Some(100_000))] gamma: Option<u32>,
) {
    let mut info = png::Info::with_size(width, 1);
    info.color_type = color;
    info.bit_depth = png::BitDepth::from_u8(bits).expect("a depth that a PNG has");
    if color == png::ColorType::Indexed {
        info.palette = Some((&[1, 2, 3, 4, 5, 6]).into());
    }
    info.source_gamma = gamma.map(png::ScaledFloat::from_scaled);
    let file = png_of(info, stored);
    assert_eq!(
        file.array_windows().any(|name| name == b"gAMA"),
        gamma.is_some()
    );
    let samples = simple::stored_samples_of_a_png(&file).expect("it decodes");
    assert_eq!(samples, expected);
}

/// The transparency of a palette is an alpha for each of its first colours, and
/// that of any other picture is the one colour that is transparent.
#[rstest]
#[case::of_a_palette(png::ColorType::Indexed, 8, &[7], &[1, 0], &[4, 5, 6, 255, 1, 2, 3, 7])]
#[case::of_gray(png::ColorType::Grayscale, 8, &[0, 9], &[9, 8], &[9, 0, 8, 255])]
#[case::of_deep_gray(
    png::ColorType::Grayscale,
    16,
    &[1, 2],
    &[1, 2, 1, 3],
    &[1, 2, 0, 0, 1, 3, 255, 255]
)]
fn the_stored_samples_of_a_transparent_png(
    #[case] color: png::ColorType,
    #[case] bits: u8,
    #[case] transparent: &[u8],
    #[case] stored: &[u8],
    #[case] expected: &[u8],
) {
    let mut info = png::Info::with_size(2, 1);
    info.color_type = color;
    info.bit_depth = png::BitDepth::from_u8(bits).expect("a depth that a PNG has");
    if color == png::ColorType::Indexed {
        info.palette = Some((&[1, 2, 3, 4, 5, 6]).into());
    }
    info.trns = Some(transparent.into());
    let samples = simple::stored_samples_of_a_png(&png_of(info, stored)).expect("it decodes");
    assert_eq!(samples, expected);
}

/// The same, stating the `orientation`.
fn turned_png(orientation: u16) -> Vec<u8> {
    png_with(exif_of(orientation))
}

/// What `request` makes of `file`, served as PNG.
pub(crate) fn answered(file: &[u8], request: &str) -> Raster {
    let mut master = open_master(
        Cursor::new(file.to_vec()),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the master is served");
    let (width, height) = master.dimensions();
    let asked = ImageRequest::parse(request).expect("a valid request");
    let limits = Ceilings::new(NonZeroU32::MAX, NonZeroU32::MAX, NonZeroU64::MAX);
    let plan = evaluate(&asked, width, height, master.layout(), limits).expect("it is in bounds");
    served(execute(master.as_mut(), &plan, JpegQuality::DEFAULT).expect("the master decodes"))
}

/// What `vips autorot` makes of `file`, which it reads by the name `input`.
fn autorotated((input, file): (&str, &[u8])) -> Raster {
    let step = Step::program("vips", &["autorot", &strictly(input), "upright.png"]);
    served(run((input, file), &[step], "upright.png").expect("libvips turns it"))
}

/// The picture is libvips's, which applies the same tag.
#[rstest]
#[case::a_tiff(TIFF_INPUT, turned_tiff)]
#[case::a_png("in.png", turned_png)]
fn a_master_stored_turned_is_served_as_viewed(
    #[case] input: &str,
    #[case] stored: fn(u16) -> Vec<u8>,
    #[values(1, 2, 3, 4, 5, 6, 7, 8)] orientation: u16,
) {
    let file = stored(orientation);
    assert_same(
        input,
        &answered(&file, "full/max/0/default.png"),
        &autorotated((input, &file)),
    );
}

#[rstest]
fn a_region_of_a_turned_master_is_cut_from_its_whole_picture(
    #[values(1, 2, 3, 4, 5, 6, 7, 8)] orientation: u16,
) {
    let file = turned_tiff(orientation);
    let picture = answered(&file, "full/max/0/default.png");
    for (x, y, width, height) in [(0, 0, 9, 5), (3, 7, 20, 11), (17, 2, 1, 30), (30, 31, 5, 4)] {
        let mut cut = picture.zeroed_like(width, height).expect("it is small");
        let rect = CopyRect {
            src_x: x,
            src_y: y,
            width,
            height,
        };
        cut.blit(&picture, rect, 0, 0).expect("it is inside");
        let region = format!("{x},{y},{width},{height}");
        assert_same(
            &region,
            &answered(&file, &format!("{region}/max/0/default.png")),
            &cut,
        );
    }
}

/// Each size a turned pyramid lists is one of its levels, and is decoded from
/// that level alone.
#[test]
fn a_turned_pyramid_is_drawn_from_its_levels() {
    let mut master = open_master(
        Cursor::new(stating(PYRAMID, 6)),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the pyramid opens");
    let (width, height) = master.dimensions();
    let whole_crop = CropRect {
        x: 0,
        y: 0,
        width,
        height,
    };
    let sizes = [(192, 256), (384, 512), (768, 1024)];
    let listed = master.describe().sizes;
    assert_eq!(
        listed
            .iter()
            .map(|size| (size.width, size.height))
            .collect::<Vec<_>>(),
        sizes
    );
    for (across, down) in sizes {
        let level = master
            .decode_crop(whole_crop, (nonzero(across), nonzero(down)))
            .expect("the level decodes");
        assert_eq!((level.width(), level.height()), (across, down));
    }
}

#[rstest]
#[case::by_a_half(3, (16, Some(32)))]
#[case::by_a_quarter(8, (32, Some(16)))]
fn the_sides_of_a_tile_turn_with_the_picture(
    #[case] orientation: u16,
    #[case] sides: (u32, Option<u32>),
) {
    let image = TiledImage {
        tile: (16, 32),
        tiles: vec![vec![0; 512]],
        ..TiledImage::gray((16, 32), |_, _| 0)
    };
    let file = stating(&file_of(&[image]), orientation);
    let master = open_master(
        Cursor::new(file),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the master is served");
    let tiles = master.describe().tiles;
    assert_eq!(
        tiles
            .iter()
            .map(|tile| (tile.width, tile.height))
            .collect::<Vec<_>>(),
        [sides]
    );
}

/// A master of one gray pixel that notes what it is told.
struct Told(mpsc::Sender<bool>);

impl Master for Told {
    fn kind(&self) -> MasterKind {
        MasterKind::Png
    }

    fn dimensions(&self) -> (NonZeroU32, NonZeroU32) {
        (NonZeroU32::MIN, NonZeroU32::MIN)
    }

    fn layout(&self) -> Layout {
        Layout::Gray8
    }

    fn describe(&self) -> ImageDescription {
        Ladder::new(self.dimensions()).describe(None)
    }

    fn decode_crop(
        &mut self,
        _crop: CropRect,
        _output: (NonZeroU32, NonZeroU32),
    ) -> Result<Raster, CodecError> {
        Err(CodecError::corrupt("it has no picture"))
    }

    fn advisories(&self) -> Vec<Advice> {
        vec![advice_on_orientation(&Err("so it is".to_owned())).expect("there is advice")]
    }

    fn colour(&self) -> Option<&str> {
        Some("its own")
    }

    fn set_internal_parallelism(&mut self, allow: bool) {
        self.0.send(allow).expect("the test listens");
    }
}

/// What does not turn with the picture is the stored master's.
#[test]
fn a_turned_master_is_otherwise_the_one_that_is_stored() {
    let (tell, told) = mpsc::channel();
    let stored = Told(tell);
    let advice = stored.advisories();
    assert_eq!(stored.orientation(), None);
    let mut turned = as_viewed(Box::new(stored), &Orientation::stated(6));
    assert_eq!(turned.orientation().map(Orientation::value), Some(6));
    assert_eq!(turned.kind(), MasterKind::Png);
    assert_eq!(turned.layout(), Layout::Gray8);
    assert_eq!(turned.advisories(), advice);
    assert_eq!(turned.colour(), Some("its own"));
    turned.set_internal_parallelism(true);
    turned.set_internal_parallelism(false);
    assert_eq!(told.try_iter().collect::<Vec<_>>(), [true, false]);
}

/// The advice on a master whose orientation cannot be read, for this reason.
fn unread_orientation(why: &str) -> String {
    format!(
        "its orientation cannot be read, so it is served as stored: {why} \u{2014} if it is shown \
        turned, write its orientation tag again, from 1 to 8"
    )
}

#[rstest]
#[case::of_no_such_number(turned_tiff(9), "it is 9, and there are 1 to 8")]
#[case::in_exif(turned_png(9), "it is 9, and there are 1 to 8")]
#[case::in_a_block_cut_short(
    png_with(exif_of(6).into_iter().take(20).collect()),
    "Truncated IFD"
)]
#[case::in_a_block_of_no_byte_order(png_with(b"no order".to_vec()), "Invalid TIFF byte order")]
#[case::in_exif_as_text(png_with(retagged_as_text(exif_of(6))), "it is not a whole number")]
#[case::of_zero(turned_tiff(0), "it is 0, and there are 1 to 8")]
#[case::that_is_text(
    retagged_as_text(turned_tiff(6)),
    "format error: image contains invalid tag"
)]
fn an_orientation_that_is_not_read_is_advised_on(#[case] file: Vec<u8>, #[case] why: &str) {
    let master = open_master(
        Cursor::new(file.clone()),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the master is served");
    assert_eq!(master.orientation(), None);
    assert_eq!(
        advice_of(master.as_ref()).to_string(),
        unread_orientation(why)
    );
    assert_same("as stored", &served(file), &served(turned_tiff(1)));
}

/// `file` with its orientation said to be text.
fn retagged_as_text(mut file: Vec<u8>) -> Vec<u8> {
    let entry = file
        .windows(4)
        .rposition(|bytes| bytes == [0x12, 1, 3, 0])
        .expect("the file has the tag");
    file.splice(entry..entry.saturating_add(4), [0x12, 1, 2, 0]);
    file
}

/// The copy states the orientation too, so it is viewed as the master is.
#[test]
fn the_command_told_keeps_the_way_up() {
    let strip = Strip::varied(RGB, 8, &[]);
    let file = stating(&strip.file(), 6);
    let copy = copied("a turned TIFF", &file, &told_of(&file));
    assert_same(
        "a turned TIFF",
        &served(copy.file),
        &autorotated((TIFF_INPUT, &file)),
    );
}

/// The committed picture whose masters of other colours these tests make.
const KNOWN: &[u8] = include_bytes!("../../../../tests/fixtures/rgb_plain.png");

/// How libvips is told to write a TIFF that is served.
const IN_TILES: &str = "tile,tile_width=256,tile_height=256,compression=deflate";

/// [`KNOWN`] as libvips converts it to the colours of the profile that it calls
/// `profile`, in samples of so many bits: a file of this `name`, whose options
/// are after it. As sRGB is no profile's until it is said to be, it is.
fn exported(name: &str, options: &str, profile: &str, depth: u8) -> Vec<u8> {
    let steps = [
        Step::program(
            "vips",
            &["icc_import", "in.png", "lab.v", "--input-profile", "srgb"],
        ),
        Step::program(
            "vips",
            &[
                "icc_export",
                "lab.v",
                &format!("{name}[{options}]"),
                "--output-profile",
                profile,
                "--depth",
                &depth.to_string(),
            ],
        ),
    ];
    run(("in.png", KNOWN), &steps, name).expect("libvips converts it")
}

/// The picture in the PNG `file` as a TIFF in tiles, its samples as they are,
/// which says that their colours are those of the `profile`.
fn labelled(file: &[u8], profile: &[u8]) -> Vec<u8> {
    let step = Step::program(
        "vips",
        &[
            "tiffsave",
            "in.png",
            "made.tif",
            "--tile",
            "--tile-width",
            "256",
            "--tile-height",
            "256",
            "--compression",
            "deflate",
            "--profile",
            "stated.icc",
        ],
    );
    let files = [("in.png", file), ("stated.icc", profile)];
    let [made] = run_on(&files, &[step], ["made.tif"]).expect("libvips labels it");
    made
}

/// The gray PNG that these tests label with profiles.
fn gray_png() -> Vec<u8> {
    let step = Step::program(
        "vips",
        &["extract_band", "in.png", "gray.png[keep=none]", "1"],
    );
    run(("in.png", KNOWN), &[step], "gray.png").expect("libvips takes one channel")
}

/// What a master says its colours are, and what is advised of it.
fn said_of(file: &[u8]) -> (Option<String>, Vec<String>) {
    let master = open_master(
        Cursor::new(file.to_vec()),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the master is served");
    let advice = master.advisories();
    (
        master.colour().map(str::to_owned),
        advice.into_iter().map(|each| each.what).collect(),
    )
}

#[test]
fn a_master_is_served_in_the_colours_its_profile_states() {
    let master = exported("made.tif", IN_TILES, "p3", 16);
    assert_near(
        "16 bits in Display P3",
        &served(master),
        &served(KNOWN.to_vec()),
        2,
    );
}

/// A pyramid is one picture: each level is converted by the first image's
/// profile, though it may have none of its own.
#[test]
fn a_level_is_converted_as_its_picture_is() {
    let master = exported("made.tif", &format!("{IN_TILES},pyramid"), "p3", 8);
    let page = Step::program(
        "vips",
        &["tiffload", "made.tif", "level.png", "--page", "1"],
    );
    let level = run(("made.tif", &master), &[page], "level.png").expect("libvips reads it");
    let (right, most) = converted_by_vips(("level.png", &level), Model::Rgb, false);
    let mut tiff =
        TiffPyramid::open(Cursor::new(master), &Engine::default()).expect("the master opens");
    let base = tiff.ladder.level(1).expect("it has a level");
    let made = tiff
        .decode_region(1, 0, 0, nonzero(base.width), nonzero(base.height))
        .expect("the level decodes");
    assert_near("the second level", &made, &right, most);
}

#[rstest]
#[case::tiff_of_8_bits("made.tif", IN_TILES, 8)]
#[case::tiff_of_16_bits("made.tif", IN_TILES, 16)]
#[case::jpeg("made.jpg", "Q=90", 8)]
fn inks_are_served_as_their_profile_states(
    #[case] name: &str,
    #[case] options: &str,
    #[case] depth: u8,
) {
    let master = exported(name, options, "cmyk", depth);
    let (right, most) = converted_by_vips((name, &master), Model::Cmyk, depth == 16);
    assert_near(name, &served(master), &right, most);
}

#[rstest]
fn inks_with_no_profile_are_served_as_what_they_leave_of_white(
    #[values(Chunky, Planar)] planes: PlanarConfiguration,
) {
    let size = (300, 200);
    let made = served(cmyk(size, (128, 128), planes));
    assert_same("8 bits", &made, &of_inks(size));
}

#[test]
fn deep_inks_with_no_profile_are_served_as_what_they_leave_of_white() {
    let (strip, right) = of_cmyk(16, &[]);
    let master = file_of(&[TiledImage {
        size: SIZE,
        tile: SIZE,
        color: CMYK,
        samples: 4,
        bits: 16,
        tiles: vec![strip.data],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }]);
    assert_same("16 bits", &served(master), &right);
}

#[rstest]
#[case::gray(gray_png, ColorProfile::new_gray_with_gamma(1.8), Model::Gray)]
#[case::rgb(|| KNOWN.to_vec(), ColorProfile::new_adobe_rgb(), Model::Rgb)]
fn a_tiff_is_converted_by_the_profile_in_it(
    #[case] picture: fn() -> Vec<u8>,
    #[case] profile: ColorProfile,
    #[case] model: Model,
) {
    let master = labelled(&picture(), &encoded(&profile));
    let name = description(&profile);
    assert_eq!(said_of(&master), (Some(name), Vec::new()));
    let (right, most) = converted_by_vips(("in.tif", &master), model, false);
    assert_ne!(
        served(picture()).data(),
        right.data(),
        "the profile is another's than sRGB"
    );
    assert_near("a TIFF", &served(master), &right, most);
}

#[rstest]
#[case::of_libvips(exported("made.tif", IN_TILES, "srgb", 8))]
#[case::of_the_engine(labelled(KNOWN, &encoded(&ColorProfile::new_srgb())))]
fn a_master_that_is_srgb_is_served_as_it_is_stored(#[case] master: Vec<u8>) {
    let plain = Step::program("vips", &["tiffload", "in.tif", "plain.png[keep=none]"]);
    let stored = run(("in.tif", &master), &[plain], "plain.png").expect("libvips reads it");
    assert_same("sRGB", &served(master), &served(stored));
}

#[rstest]
#[case::cut_short(
    KNOWN.to_vec(),
    encoded(&ColorProfile::new_display_p3()).into_iter().take(200).collect(),
    "Invalid ICC profile"
)]
#[case::of_other_samples(
    gray_png(),
    encoded(&ColorProfile::new_display_p3()),
    "it is a profile of Rgb samples, and these are Gray"
)]
#[case::longer_than_is_read(
    KNOWN.to_vec(),
    [encoded(&ColorProfile::new_display_p3()), vec![0; 10 << 20]].concat(),
    "Invalid ICC profile"
)]
fn a_profile_that_cannot_be_read_is_none(
    #[case] picture: Vec<u8>,
    #[case] profile: Vec<u8>,
    #[case] why: &str,
) {
    let master = labelled_as_it_is(&picture, &profile);
    let advice =
        format!("the colour profile cannot be read, and the master is served as sRGB ({why})");
    assert_eq!(said_of(&master), (None, vec![advice]));
    assert_same(why, &served(master), &served(picture));
}

/// The master of [`labelled_as_it_is`], with a profile that it says is at
/// `place` and after.
fn with_its_profile_at(place: usize, profile: &[u8]) -> Vec<u8> {
    let mut master = labelled_as_it_is(KNOWN, profile);
    let [low, high] = Tag::IccProfile.to_u16().to_le_bytes();
    let entry = master
        .windows(4)
        .position(|head| head == [low, high, 1, 0])
        .expect("it has the tag, of bytes");
    let start = u32::try_from(place).expect("it is a small file");
    for (byte, new) in master
        .iter_mut()
        .skip(entry)
        .skip(8)
        .zip(start.to_le_bytes())
    {
        *byte = new;
    }
    master
}

/// The entry says that the profile goes on past the end of the file.
#[test]
fn a_profile_that_the_file_ends_within_is_none() {
    let profile = encoded(&ColorProfile::new_display_p3());
    let length = labelled_as_it_is(KNOWN, &profile).len();
    let master = with_its_profile_at(length.saturating_sub(200), &profile);
    let advice = "the colour profile cannot be read, and the master is served as sRGB (Invalid \
        ICC profile)";
    assert_eq!(said_of(&master), (None, vec![advice.to_owned()]));
    assert_same("cut", &served(master), &served(KNOWN.to_vec()));
}

/// A disk that fails says nothing of the master, which is not served in colours
/// that may be wrong.
#[test]
fn a_profile_that_the_disk_does_not_give_is_an_error() {
    let profile = encoded(&ColorProfile::new_display_p3());
    let length = labelled_as_it_is(KNOWN, &profile).len();
    let master = [with_its_profile_at(length, &profile), profile].concat();
    let sound = u64::try_from(length).expect("it is a small file");
    assert_eq!(
        opened_noting(master.leak(), sound).0,
        Err("corrupt master: cannot read the profile: the disk is gone".to_owned())
    );
}

/// The picture in a `png` as a TIFF of one tile, with the bytes `profile`
/// for its profile, whatever they are: libvips writes none that it cannot read.
fn labelled_as_it_is(png: &[u8], profile: &[u8]) -> Vec<u8> {
    let picture = served(png.to_vec());
    let is_gray = picture.layout() == Layout::Gray8;
    let side = |length: u32| length.next_multiple_of(16);
    let mut tile = Raster::zeroed(
        side(picture.width()),
        side(picture.height()),
        picture.layout(),
    )
    .expect("the tile is small");
    let all = CopyRect {
        src_x: 0,
        src_y: 0,
        width: picture.width(),
        height: picture.height(),
    };
    tile.blit(&picture, all, 0, 0).expect("the tile holds it");
    let mut file = Cursor::new(Vec::new());
    let mut write = || -> TiffResult<()> {
        let mut encoder = TiffEncoder::new(&mut file)?;
        let mut directory = encoder.image_directory()?;
        let offset = u32::try_from(directory.write_data(tile.data())?)?;
        let samples: u16 = if is_gray { 1 } else { 3 };
        for (tag, value) in [
            (Tag::ImageWidth, picture.width()),
            (Tag::ImageLength, picture.height()),
            (Tag::TileWidth, tile.width()),
            (Tag::TileLength, tile.height()),
            (Tag::TileOffsets, offset),
            (Tag::TileByteCounts, u32::try_from(tile.data().len())?),
        ] {
            directory.write_tag(tag, value)?;
        }
        let color = if is_gray { BlackIsZero } else { RGB };
        directory.write_tag(Tag::PhotometricInterpretation, color.to_u16())?;
        directory.write_tag(Tag::SamplesPerPixel, samples)?;
        directory.write_tag(Tag::BitsPerSample, vec![8_u16; samples.into()].as_slice())?;
        directory.write_tag(Tag::Compression, CompressionMethod::None.to_u16())?;
        directory.write_tag(Tag::IccProfile, profile)?;
        directory.finish()
    };
    write().expect("the TIFF encodes");
    file.into_inner()
}

/// The commands a TIFF is told keep the profile, by which the copy is converted
/// as the master would be.
#[test]
fn the_commands_told_keep_the_profile() {
    let in_a_strip = exported("made.tif", "compression=deflate", "p3", 16);
    copy_of(
        "Display P3 in strips",
        &in_a_strip,
        &served(exported("made.tif", IN_TILES, "p3", 16)),
    );
}

/// libvips hands on the code points of a master it has converted. They are not
/// those of the reference, which is in sRGB.
#[test]
fn a_reference_is_read_as_it_was_written() {
    let picture = served(KNOWN.to_vec());
    let labelled = |has_code_points: bool| {
        let mut info = png::Info::with_size(picture.width(), picture.height());
        info.color_type = png::ColorType::Rgb;
        info.icc_profile = Some(encoded(&ColorProfile::new_display_p3()).into());
        let mut file = Vec::new();
        png::Encoder::with_info(&mut file, info)
            .and_then(png::Encoder::write_header)
            .and_then(|mut writer| {
                if has_code_points {
                    // Those of Display P3, of the full range.
                    writer.write_chunk(ChunkType(*b"cICP"), &[12, 13, 0, 1])?;
                }
                writer.write_image_data(picture.data())
            })
            .expect("the picture encodes");
        file
    };
    let [by_profile, by_both] =
        [false, true].map(|has| converted_by_vips(("in.png", &labelled(has)), Model::Rgb, false).0);
    assert_same("with code points too", &by_both, &by_profile);
    assert_eq!(
        said_of(&labelled(true)).0.as_deref(),
        Some("code points 12 and 13 (cICP)")
    );
}

/// A step that changes the colours leaves the profile, and one that lays alpha
/// over white does so before the colours are converted.
#[rstest]
#[case::alpha(&[Step::program("vips", &["addalpha", "in.tif", "made.tif"])])]
#[case::lab(&[
    Step::program("vips", &["colourspace", "in.tif", "made.v", "lab"]),
    Step::program("vips", &["tiffsave", "made.v", "made.tif"]),
])]
fn a_profile_beside_alpha_or_lab_is_told_in_words(#[case] steps: &[Step]) {
    let labelled = exported("made.tif", IN_TILES, "p3", 8);
    let master = run(("in.tif", &labelled), steps, "made.tif").expect("libvips makes it");
    let told = told_of(&master);
    assert_eq!(told.first, Some(MADE_PLAIN), "{steps:?}");
}

/// One side is past what the `zune` decoders take by themselves, and the
/// pixels are few.
#[rstest]
#[case::jpeg((LONG_SIDE, 64), &["jpegsave", "--Q", "95"], "out.jpg")]
#[case::tall_jpeg((64, LONG_SIDE), &["jpegsave", "--Q", "95"], "out.jpg")]
#[case::bmp((LONG_SIDE, 64), &["magicksave", "--format", "bmp"], "out.bmp")]
#[case::ppm((LONG_SIDE, 64), &["ppmsave"], "out.ppm")]
fn a_side_past_the_decoders_default_is_served(
    #[case] size: (u16, u16),
    #[case] saves: &[&str],
    #[case] output: &str,
) {
    let samples: Vec<_> = places(size)
        .flat_map(|(x, y)| [1, 2, 3].map(|channel| sample_at(x / 16, y / 16, channel)))
        .collect();
    let file = saved_as(size, &samples, saves, output);
    let pixels = decoded_by_vips(size, output, &file);
    // The two JPEG decoders round luma and chroma each its own way.
    let most = u8::from(output == "out.jpg");
    assert_near(&saves.join(" "), &served(file), &pixels, most);
}

/// [`KNOWN`] in Display P3, as the file `output` that these `saves` make of it.
fn in_p3(saves: &[&str], output: &str) -> Vec<u8> {
    let steps = [
        Step::program(
            "vips",
            &["icc_import", "in.png", "lab.v", "--input-profile", "srgb"],
        ),
        Step::program(
            "vips",
            &[
                "icc_export",
                "lab.v",
                "p3.v",
                "--output-profile",
                "p3",
                "--depth",
                "8",
            ],
        ),
        saving(saves, "p3.v", output),
    ];
    run(("in.png", KNOWN), &steps, output).expect("libvips converts it")
}

#[rstest]
#[case::webp(&["webpsave", "--lossless"], "out.webp")]
#[case::bmp(&["magicksave", "--format", "bmp"], "out.bmp")]
fn a_webp_and_a_bmp_are_served_in_the_colours_their_profile_states(
    #[case] saves: &[&str],
    #[case] output: &str,
) {
    let file = in_p3(saves, output);
    let (right, most) = converted_by_vips((output, &file), Model::Rgb, false);
    assert_near(output, &served(file.clone()), &right, most);
    assert_eq!(
        said_of(&file),
        (Some("sP3C".to_owned()), Vec::new()),
        "{output}"
    );
}

/// `vips` does not read the profile of a GIF: it is put in what `vips` decodes
/// of the frame.
#[test]
fn a_gif_is_served_in_the_colours_its_profile_states() {
    let file = in_p3(&["magicksave", "--format", "gif"], "out.gif");
    let label = Step::program(
        "vips",
        &["pngsave", "out.gif", "frame.png", "--profile", "p3"],
    );
    let frame = run(("out.gif", &file), &[label], "frame.png").expect("libvips labels it");
    let (right, most) = converted_by_vips(("frame.png", &frame), Model::Rgb, false);
    assert_near("a GIF", &served(file.clone()), &right, most);
    assert_eq!(said_of(&file), (Some("sP3C".to_owned()), Vec::new()));
}

/// The chunk that holds the pixels of the committed WebP of [`KNOWN`], which has
/// others.
pub(super) fn webp_pixels() -> &'static [u8] {
    let whole = include_bytes!("../../../../tests/fixtures/rgb_plain.webp");
    let at = whole.array_windows().position(|name| name == b"VP8L");
    let chunk = whole
        .get(at.expect("it is lossless")..)
        .expect("it is there");
    let (_, after) = chunk.split_first_chunk::<4>().expect("a name");
    let (length, _) = after.split_first_chunk().expect("a length");
    let held = usize::try_from(u32::from_le_bytes(*length)).expect("it is short");
    let padded = held.next_multiple_of(2).saturating_add(8);
    chunk.get(..padded).expect("it is whole")
}

/// A WebP of [`KNOWN`] with this EXIF `block`.
fn webp_with(block: &[u8]) -> Vec<u8> {
    webp(&[
        webp_canvas(0x08, (512, 384)),
        webp_pixels().to_vec(),
        webp_chunk(*b"EXIF", block),
    ])
}

/// The block follows the six letters that start it in a JPEG, as libvips writes
/// it, or stands alone, as the format has it.
#[rstest]
fn a_webp_stored_turned_is_served_as_viewed(#[values(1, 2, 3, 4, 5, 6, 7, 8)] orientation: u16) {
    let block = exif_of(orientation);
    let led = webp_with(&[b"Exif\0\0", block.as_slice()].concat());
    let viewed = autorotated(("in.webp", &led));
    let full = "full/max/0/default.png";
    assert_same("led by its letters", &answered(&led, full), &viewed);
    assert_same("alone", &answered(&webp_with(&block), full), &viewed);
}

#[test]
fn an_orientation_of_a_webp_that_is_not_read_is_advised_on() {
    let (_, said) = said_of(&webp_with(b"II"));
    assert!(
        matches!(&*said, [one] if one.starts_with("its orientation cannot be read")),
        "{said:?}"
    );
}
/// What lays a picture over white in libvips, rounded to the nearest: of whole
/// numbers, `flatten` rounds down.
const OVER_WHITE: [Operation; 4] = [
    ("cast", &["double"]),
    ("flatten", &["--background", "255"]),
    ("round", &["rint"]),
    ("cast", &["uchar"]),
];

/// An operation of `vips`, and what follows its input and its output.
type Operation = (&'static str, &'static [&'static str]);

/// What libvips reads of a TIFF, strictly, once the `operations` have made
/// another of it: each reads the last one's output, the first the TIFF.
fn read_by_vips(file: &[u8], operations: &[Operation]) -> Vec<u8> {
    let mut read = strictly(TIFF_INPUT);
    let mut steps = Vec::new();
    for (number, (operation, arguments)) in operations.iter().enumerate() {
        let made = format!("step{number}.v");
        let files = [*operation, &read, &made];
        steps.push(Step::program("vips", &[&files, *arguments].concat()));
        read = made;
    }
    steps.push(Step::program("vips", &["rawsave", &read, "samples.raw"]));
    run((TIFF_INPUT, file), &steps, "samples.raw").expect("libvips reads it")
}

/// Check that every sample of a TIFF is served no more than `most` from these.
fn assert_served(what: &str, file: &[u8], samples: &[u8], most: u8) {
    let picture = served(file.to_vec());
    let right = Raster::new(
        picture.width(),
        picture.height(),
        picture.layout(),
        samples.to_vec(),
    );
    assert_near(what, &picture, &right.expect("as many samples"), most);
}

/// Check that regions of a TIFF 256 pixels wide, and more than 137 high, are the
/// same pixels cut from the whole of it: across the edge of two strips or tiles, off every byte of
/// 1-bit samples, and at the far corner.
fn assert_regions(what: &str, file: &[u8]) {
    let mut master = open_master(
        Cursor::new(file.to_vec()),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the master is served");
    let all = whole(master.as_mut());
    for (x, y, width, height) in [
        (0, 0, 1, 1),
        (13, 120, 101, 17),
        (3, 128, 5, all.height().wrapping_sub(128)),
        (250, all.height().wrapping_sub(5), 6, 5),
    ] {
        let crop = CropRect {
            x,
            y,
            width: nonzero(width),
            height: nonzero(height),
        };
        let region = master
            .decode_crop(crop, (crop.width, crop.height))
            .expect("the region decodes");
        let mut right = all.zeroed_like(width, height).expect("a small raster");
        let rect = CopyRect {
            src_x: x,
            src_y: y,
            width,
            height,
        };
        right.blit(&all, rect, 0, 0).expect("it is inside");
        assert_same(&format!("{what}, {crop:?}"), &region, &right);
    }
}

/// The sizes of the strips of an image are vips's own: 128 rows.
#[rstest]
#[case(&["deflate"], 0)]
#[case(&["lzw"], 0)]
#[case(&["none"], 0)]
#[case(&["jpeg"], 1)]
#[case(&["jpeg", "--Q", "95"], 0)]
#[case(&["deflate", "--tile-height", "100"], 0)]
#[case(&["jpeg", "--tile-height", "112"], 1)]
fn an_untiled_tiff_is_served(#[case] how: &[&str], #[case] most: u8) {
    let file = saved(&Strip::varied(RGB, 8, &[]), how);
    let what = how.join(" ");
    assert_served(&what, &file, &read_by_vips(&file, &[]), most);
    assert_regions(&what, &file);
}

#[test]
fn an_untiled_tiff_states_no_tiles() {
    let file = saved(&Strip::varied(RGB, 8, &[]), &["deflate"]);
    let master = open_master(
        Cursor::new(file),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the master is served");
    let size = SizeEntry {
        width: 256,
        height: 256,
    };
    assert_eq!(
        master.describe(),
        ImageDescription {
            width: nonzero(256),
            height: nonzero(256),
            tiles: vec![],
            sizes: vec![size],
        }
    );
}

/// The strip of the file is said to be of every row there may be.
#[test]
fn a_strip_that_is_declared_higher_than_its_image_is_served() {
    let strip = Strip::varied(RGB, 8, &[]);
    let file = with_a_long(&strip.file(), Tag::RowsPerStrip, u32::MAX);
    assert_served("one strip", &file, &strip.data, 0);
}

/// `file`, whose `tag` holds one number of 16 bits, with this one of 32 there.
fn with_a_long(file: &[u8], tag: Tag, value: u32) -> Vec<u8> {
    let mut long = file.to_vec();
    let entry = {
        let name = [tag.to_u16().to_le_bytes(), [3, 0], [1, 0], [0, 0]].concat();
        long.windows(8)
            .position(|entry| entry == name)
            .expect("the file has the tag")
    };
    let mut bytes = long.iter_mut().skip(entry).skip(2);
    *bytes.next().expect("its type") = 4;
    for (byte, new) in bytes.skip(5).zip(value.to_le_bytes()) {
        *byte = new;
    }
    long
}

#[rstest]
fn a_tiff_of_1_bit_samples_is_served_black_and_white(
    #[values("ccittfax4", "none", "deflate", "lzw", "packbits")] compression: &str,
    #[values(&[][..], &["--tile", "--tile-width", "48", "--tile-height", "48"])] tiles: &[&str],
    #[values(&[][..], &["--miniswhite"])] zero: &[&str],
) {
    let plain = [compression, "--predictor", "none", "--bitdepth", "1"];
    let options = [&plain, tiles, zero].concat();
    let how = options.join(" ");
    let (bitonal, pixels) = of_few_bits(BlackIsZero, 1);
    let file = saved(&bitonal, &options);
    let samples = read_by_vips(&file, &[]);
    assert!(samples.iter().all(|sample| matches!(sample, 0 | 255)));
    // The last pixels of a row are the first of a byte's no longer.
    assert_eq!(samples, pixels.data(), "{how}");
    assert_served(&how, &file, &samples, 0);
    assert_regions(&how, &file);
}

#[rstest]
fn a_tiffs_alpha_is_laid_over_white(
    #[values(BlackIsZero, RGB)] color: PhotometricInterpretation,
    #[values(ALPHA, MULTIPLIED)] alpha: u16,
    #[values(&["deflate"][..], &["deflate", "--tile"], &["lzw"], &["none", "--tile"])]
    how: &[&str],
) {
    let mut options = how.to_vec();
    if alpha == MULTIPLIED {
        options.push("--premultiply");
    }
    let file = saved(&Strip::varied(color, 8, &[ALPHA]), &options);
    let flattened = read_by_vips(&file, &OVER_WHITE);
    let what = options.join(" ");
    assert_served(&what, &file, &flattened, 0);
    assert_regions(&what, &file);
}

/// Each colour, and the alpha, has tiles of its own.
#[test]
fn a_tiffs_alpha_in_a_plane_is_laid_over_white() {
    let plane = |value| vec![value; 256];
    let of = |extra| {
        served(file_of(&[TiledImage {
            color: RGB,
            samples: 4,
            extra: Some(extra),
            planes: Planar,
            tiles: [10, 78, 100, 100].map(plane).to_vec(),
            ..TiledImage::gray((16, 16), |_, _| 0)
        }]))
    };
    assert_eq!(of(ALPHA).data(), [159, 186, 194].repeat(256));
    assert_eq!(of(MULTIPLIED).data(), [165, 233, 255].repeat(256));
}

/// Gray alone has one plane, and beside its alpha two.
#[rstest]
#[case(ALPHA, 186)]
#[case(MULTIPLIED, 233)]
fn the_alpha_of_gray_in_a_plane_is_laid_over_white(#[case] alpha: u16, #[case] seen: u8) {
    let picture = served(file_of(&[TiledImage {
        samples: 2,
        extra: Some(alpha),
        planes: Planar,
        tiles: vec![vec![78; 256], vec![100; 256]],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }]));
    assert_eq!(picture.data(), [seen; 256]);
}

#[rstest]
fn a_tiff_of_lossless_webp_is_served(
    #[values(&[][..], &["--tile"], &["--tile-height", "100"])] chunks: &[&str],
    #[values(&[][..], &[ALPHA])] extra: &[u16],
) {
    let strip = Strip::varied(RGB, 8, extra);
    let options = [&["webp", "--lossless"], chunks].concat();
    let how = options.join(" ");
    let file = saved(&strip, &options);
    let flattening: &[Operation] = if extra.is_empty() { &[] } else { &OVER_WHITE };
    assert_served(&how, &file, &read_by_vips(&file, flattening), 0);
    assert_regions(&how, &file);
}

/// An image of [`Strip::of`] in a strip, or the one tile that is the same.
fn in_a_chunk(strip: &Strip, is_tiled: bool) -> Vec<u8> {
    if !is_tiled {
        return strip.file();
    }
    file_of(&[TiledImage {
        size: strip.size,
        tile: strip.size,
        color: strip.color,
        samples: strip.samples,
        compression: strip.compression,
        predictor: strip.predictor,
        tiles: vec![strip.data.clone()],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }])
}

/// What a refusal says is not read of the first image.
fn assert_refused(file: &[u8], what: &str) {
    let refusal = refused(file).to_string();
    let named = format!("unsupported master: IFD 0 {what} \u{2014} ");
    assert!(refusal.starts_with(&named), "{refusal}");
}

/// The master was served before this was refused, with the bits of each byte in
/// the wrong order. The command reads them right.
#[rstest]
fn bits_in_the_other_order_are_refused(#[values(false, true)] is_tiled: bool) {
    let strip = Strip::varied(BlackIsZero, 8, &[]);
    let mut other = strip.clone();
    for byte in &mut other.data {
        *byte = byte.reverse_bits();
    }
    let file = with_a_tag(&in_a_chunk(&other, is_tiled), Tag::FillOrder, 2);
    assert_refused(&file, "states a FillOrder of 2, which is not read");
    copy_of("FillOrder 2", &file, &raster(SIZE, strip.data));
}

/// There is no such order, and libvips takes the bits for the ones of 1.
#[test]
fn an_order_of_bits_there_is_not_is_none() {
    let strip = Strip::varied(BlackIsZero, 8, &[]);
    let stated = with_a_tag(&strip.file(), Tag::FillOrder, 0);
    assert_served("FillOrder 0", &stated, &strip.data, 0);
}

/// The bits of a JPEG have one order, whatever the tag says.
#[rstest]
fn a_jpeg_is_served_whatever_order_of_bits_is_stated(#[values(false, true)] is_tiled: bool) {
    let strip = Strip::varied(BlackIsZero, 8, &[]);
    let (width, height) = strip.size;
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 90)
        .encode(&strip.data, width, height, jpeg_encoder::ColorType::Luma)
        .expect("the samples encode");
    let coded = Strip {
        compression: CompressionMethod::ModernJPEG,
        data: jpeg,
        ..strip
    };
    let stated = with_a_tag(&in_a_chunk(&coded, is_tiled), Tag::FillOrder, 2);
    assert_served("a JPEG", &stated, &read_by_vips(&stated, &[]), 1);
}

/// The master was served before this was refused, a prediction undone that
/// nothing had made. libtiff reads no such tag, so the command copies the
/// samples that are there.
#[rstest]
#[case(CompressionMethod::None, "None")]
#[case(CompressionMethod::PackBits, "PackBits")]
fn a_predictor_of_a_compression_that_has_none_is_refused(
    #[case] compression: CompressionMethod,
    #[case] name: &str,
    #[values(false, true)] is_tiled: bool,
) {
    let strip = Strip::varied(BlackIsZero, 8, &[]);
    let stated = Strip {
        predictor: Predictor::Horizontal,
        ..strip.compressed(compression, Predictor::None)
    };
    let file = in_a_chunk(&stated, is_tiled);
    let what = format!("states a Predictor of 2 and is compressed with {name}, which has none");
    assert_refused(&file, &what);
    copy_of(&what, &file, &raster(SIZE, strip.data));
}

#[test]
fn what_group_4_is_not_read_of_is_refused_when_opened() {
    let (bitonal, pixels) = of_few_bits(BlackIsZero, 1);
    let fax = saved(
        &bitonal,
        &["ccittfax4", "--bitdepth", "1", "--tile-height", "256"],
    );
    let high = with_a_long(&fax, Tag::RowsPerStrip, u32::MAX);
    assert_refused(
        &high,
        "has strips of 256\u{d7}256 pixels compressed with Fax4, one side of them 4294967295, \
        which is read up to 65535",
    );
    copy_of("a high strip", &high, &pixels);
}

#[test]
fn bits_with_a_predictor_are_refused_when_opened() {
    let strip = Strip {
        bits: 1,
        compression: CompressionMethod::LZW,
        predictor: Predictor::Horizontal,
        ..Strip::of(BlackIsZero, 8, &[0], &[])
    };
    let what = "states a Predictor of 2 for 1-bit samples, which is not read";
    assert_refused(&strip.file(), what);
}

#[rstest]
#[case(BlackIsZero, 8, &[], CompressionMethod::Fax4, "read of 1-bit gray alone")]
#[case(
    CMYK,
    8,
    &[ALPHA],
    CompressionMethod::ModernJPEG,
    "read of samples of 8 bits and up to 4 to a pixel alone"
)]
#[case(BlackIsZero, 1, &[], CompressionMethod::ModernJPEG, "read of samples of 8 bits and up to 4 to a pixel alone")]
#[case(BlackIsZero, 8, &[], CompressionMethod::WebP, "read of 8-bit RGB with its samples together alone")]
#[case(RGB, 16, &[], CompressionMethod::WebP, "read of 8-bit RGB with its samples together alone")]
#[case(BlackIsZero, 8, &[], CompressionMethod::ZSTD, "not read")]
#[case(BlackIsZero, 1, &[], CompressionMethod::Fax3, "not read")]
#[case(RGB, 8, &[], CompressionMethod::JPEG, "not read")]
fn a_compression_not_read_of_such_samples_is_refused_when_opened(
    #[case] color: PhotometricInterpretation,
    #[case] bits: u16,
    #[case] extra: &[u16],
    #[case] compression: CompressionMethod,
    #[case] why: &str,
) {
    let samples = usize::from(colours_of(color)).saturating_add(extra.len());
    let strip = Strip {
        bits,
        compression,
        ..Strip::of(color, 8, &vec![0; samples], extra)
    };
    let what = format!("is compressed with {compression:?}, which is {why}");
    assert_refused(&strip.file(), &what);
}

/// A pixel's samples are together in every WebP.
#[test]
fn planes_of_webp_are_refused_when_opened() {
    let file = file_of(&[TiledImage {
        color: RGB,
        samples: 3,
        planes: Planar,
        compression: CompressionMethod::WebP,
        tiles: vec![Vec::new(); 3],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }]);
    let why = "is compressed with WebP, which is read of 8-bit RGB with its samples together alone";
    assert_refused(&file, why);
}

/// The decoder would drop the alpha, or take another sample for it.
#[rstest]
#[case(RGB, &[FURTHER, ALPHA], 5)]
#[case(RGB, &[ALPHA, MULTIPLIED], 5)]
#[case(RGB, &[ALPHA], 5)]
fn an_alpha_that_is_not_the_one_after_the_colour_is_refused(
    #[case] color: PhotometricInterpretation,
    #[case] extra: &[u16],
    #[case] samples: usize,
) {
    let strip = Strip::of(color, 8, &vec![9; samples], extra);
    let what = format!(
        "has {samples} samples to a pixel of {color:?}, of which it says {extra:?}: alpha is read \
        where it is the first after the colour, and the only one"
    );
    assert_refused(&strip.file(), &what);
}

#[rstest]
#[case(WhiteIsZero, &[ALPHA], "is WhiteIsZero, 2\u{d7}8-bit")]
#[case(YCbCr, &[ALPHA], "is YCbCr, 4\u{d7}8-bit")]
#[case(BlackIsZero, &[ALPHA, FURTHER], "is BlackIsZero, 3\u{d7}8-bit")]
fn alpha_the_decoder_does_not_give_right_is_refused(
    #[case] color: PhotometricInterpretation,
    #[case] extra: &[u16],
    #[case] what: &str,
) {
    let samples = usize::from(colours_of(color)).saturating_add(extra.len());
    let strip = Strip::of(color, 8, &vec![9; samples], extra);
    let served = "where gray of 1, 8 and 16 bits, and RGB and CMYK of 8 and 16 bits, are served";
    assert_refused(&strip.file(), &format!("{what} (Uint, Chunky), {served}"));
}

/// A drop of a sample is what the decoder gets wrong (issue #423), and an alpha
/// is not dropped: `a_tiffs_alpha_is_laid_over_white` has both.
#[rstest]
#[case(
    CompressionMethod::Deflate,
    Predictor::Horizontal,
    "stored with a predictor"
)]
#[case(CompressionMethod::LZW, Predictor::None, "compressed with LZW")]
fn a_sample_the_decoder_drops_wrongly_is_refused(
    #[case] compression: CompressionMethod,
    #[case] predictor: Predictor,
    #[case] why: &str,
    #[values(&[FURTHER][..], &[ALPHA, FURTHER])] extra: &[u16],
) {
    let strip = Strip::varied(RGB, 8, extra).compressed(compression, predictor);
    let samples = strip.samples;
    let what = format!("has {samples} samples to a pixel of RGB, {why}, which is not read");
    assert_refused(&strip.file(), &what);
}

/// A gray JPEG of these sides.
fn a_jpeg((width, height): (u16, u16)) -> Vec<u8> {
    let samples = vec![7; usize::from(width).saturating_mul(height.into())];
    let mut file = Vec::new();
    jpeg_encoder::Encoder::new(&mut file, 90)
        .encode(&samples, width, height, jpeg_encoder::ColorType::Luma)
        .expect("the samples encode");
    file
}

/// A lossless WebP of these sides.
fn a_webp((width, height): (u16, u16)) -> Vec<u8> {
    let samples = vec![
        7;
        usize::from(width)
            .saturating_mul(height.into())
            .saturating_mul(3)
    ];
    let mut file = Vec::new();
    image_webp::WebPEncoder::new(Cursor::new(&mut file))
        .encode(
            &samples,
            width.into(),
            height.into(),
            image_webp::ColorType::Rgb8,
        )
        .expect("the samples encode");
    file
}

/// The first of two tiles is sound. The other's own frame is of other sides
/// than the tile, and was served sheared where it was a wider JPEG.
#[rstest]
fn a_tile_whose_frame_is_not_of_its_sides_is_never_served(
    #[values((32, 16), (8, 16), (16, 32), (16, 8))] own: (u16, u16),
    #[values(false, true)] is_webp: bool,
) {
    let name = if is_webp { "WebP" } else { "JPEG" };
    let coded = if is_webp { a_webp } else { a_jpeg };
    let (compression, color, samples) = if is_webp {
        (CompressionMethod::WebP, RGB, 3)
    } else {
        (CompressionMethod::ModernJPEG, BlackIsZero, 1)
    };
    let image = TiledImage {
        size: (32, 16),
        color,
        samples,
        compression,
        tiles: vec![coded((16, 16)), coded(own)],
        ..TiledImage::gray((16, 16), |_, _| 0)
    };
    let mut tiff = TiffPyramid::open(Cursor::new(file_of(&[image])), &Engine::default())
        .expect("no tile is read");
    let mut tile = |left| {
        tiff.decode_region(0, left, 0, nonzero(16), nonzero(16))
            .map(|raster| raster.data().iter().all(|sample| *sample == 7))
            .map_err(|err| err.to_string())
    };
    assert_eq!(tile(0), Ok(true));
    let fault = format!(
        "16\u{d7}16 pixels and in one of them a {name} of {}\u{d7}{}",
        own.0, own.1
    );
    assert_eq!(tile(16), Err(refusal_of_tiles(0, &fault)));
    assert_eq!(tile(0), Ok(true), "the sound one is served after it");
}

#[test]
fn a_large_untiled_tiff_is_advised() {
    let opened = |size: (u16, u16)| {
        let samples = usize::from(size.0).saturating_mul(size.1.into());
        let strip = Strip {
            size,
            data: (0..=250).cycle().take(samples).collect(),
            ..Strip::of(BlackIsZero, 8, &[0], &[])
        };
        let file = strip.file();
        let master = open_master(
            Cursor::new(file.clone()),
            DEFAULT_MAX_DECODE_PIXELS,
            &Engine::default(),
        )
        .expect("the master is served");
        (file, master)
    };
    let (file, mut large) = opened((2001, 2000));
    let advice = advice_of(large.as_ref());
    assert_eq!(
        advice.what,
        "large untiled TIFF: each request decodes every strip it touches, and each strip is as \
        wide as the image"
    );
    let pixels = whole(large.as_mut());
    remedied("untiled", &file, &advice.remedy, &Held::Whole(&pixels));
    let (_, small) = opened((2000, 2000));
    assert_eq!(small.advisories(), []);
}

/// The decoder makes its JPEG decoder with a limit on a side. libvips reads
/// such strips, and no such tiles.
#[rstest]
#[case::untiled(&[], "strips", None)]
#[case::tiled(&["--tile", "--tile-width", "16400"], "tiles", Some(STORED_PLAINLY))]
fn a_jpeg_wider_than_its_decoder_reads_is_refused_when_opened(
    #[case] tiles: &[&str],
    #[case] chunks: &str,
    #[case] words: Option<&str>,
) {
    let size = (16_400, 16);
    let strip = Strip {
        size,
        data: places(size).map(|(x, y)| sample_at(x, y, 0)).collect(),
        ..Strip::of(BlackIsZero, 8, &[0], &[])
    };
    let jpeg = |how: &[&str]| saved(&strip, &[&["jpeg", "--tile-height", "16"], how].concat());
    let file = jpeg(tiles);
    assert_refused(
        &file,
        &format!(
            "has {chunks} of 16400\u{d7}16 pixels compressed with ModernJPEG, one side of them \
            16400, which is read up to 16384"
        ),
    );
    let remedy = remedy_of(refused(&file));
    assert_eq!(remedy.first, words);
    // The strip is the same JPEG as the tile, which is stored anew so.
    let read = jpeg(&[]);
    let pixels = raster(size, read_by_vips(&read, &[]));
    let commands = Remedy::commands(remedy.commands.expect("there are commands"));
    remedied(chunks, &read, &commands, &Held::Whole(&pixels));
}

/// No WebP is of such a tile's sides, so no request for one would be served.
#[test]
fn a_webp_tile_wider_than_any_webp_is_refused_when_opened() {
    let file = file_of(&[TiledImage {
        size: (16_400, 16),
        tile: (16_400, 16),
        color: RGB,
        samples: 3,
        compression: CompressionMethod::WebP,
        tiles: vec![Vec::new()],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }]);
    let what = "has tiles of 16400\u{d7}16 pixels compressed with WebP, one side of them 16400, \
        which is read up to 16384";
    assert_refused(&file, what);
}

/// The longest side that each decoder reads is read.
#[rstest]
#[case::jpeg(0x4000, 8, &["jpeg", "--tile-height", "16"])]
#[case::fax(u16::MAX, 1, &["ccittfax4", "--bitdepth", "1", "--tile-height", "16"])]
fn a_side_at_the_limit_of_its_decoder_is_served(
    #[case] width: u16,
    #[case] bits: u16,
    #[case] how: &[&str],
) {
    let size = (width, 16);
    let row = usize::from(width).saturating_mul(bits.into()).div_ceil(8);
    let strip = Strip {
        bits,
        size,
        data: (0..=250).cycle().take(row.saturating_mul(16)).collect(),
        ..Strip::of(BlackIsZero, 8, &[0], &[])
    };
    let file = saved(&strip, how);
    assert_served(&how.join(" "), &file, &read_by_vips(&file, &[]), 0);
}

/// Inks with alpha that no profile describes, of `bits` to a sample, and the
/// light they leave of white, laid over white.
fn inks_over_white(bits: u16) -> Kind {
    let (_, light) = of_cmyk(bits, &[]);
    let (colours, _) = light.data().as_chunks::<3>();
    let seen = places(SIZE).zip(colours).flat_map(|((x, y), colour)| {
        let alpha = high(alpha_at(x, y));
        colour.map(|sample| over_white(sample, alpha))
    });
    (
        Strip::varied(CMYK, bits, &[ALPHA]),
        raster(SIZE, seen.collect()),
    )
}

#[rstest]
fn inks_are_converted_before_their_alpha_is_laid_over_white(#[values(8, 16)] bits: u16) {
    let (strip, right) = inks_over_white(bits);
    assert_same("inks with alpha", &served(strip.file()), &right);
}

/// They are divided by their alpha first, for what they leave of white is no
/// multiple of them.
#[test]
fn inks_multiplied_by_their_alpha_are_served_as_the_same_ones_that_are_not() {
    let (_, right) = inks_over_white(16);
    let strip = Strip::varied(CMYK, 16, &[MULTIPLIED]);
    assert_near("multiplied inks", &served(strip.file()), &right, 1);
}

/// The profile is of the colours, and not of what they are over white, nor of
/// the numbers that their alpha leaves of them.
#[rstest]
#[case(ALPHA, 8)]
#[case(ALPHA, 16)]
#[case(MULTIPLIED, 16)]
fn colours_are_converted_before_their_alpha_is_laid_over_white(
    #[case] alpha: u16,
    #[case] bits: u16,
) {
    let profile = encoded(&ColorProfile::new_display_p3());
    let labelled = |extra: &[u16]| {
        let file = Strip::varied(RGB, bits, extra).file();
        let step = Step::program(
            "vips",
            &[
                "tiffsave",
                "in.tif",
                "made.tif",
                "--compression",
                "deflate",
                "--profile",
                "stated.icc",
            ],
        );
        let files = [("in.tif", file.as_slice()), ("stated.icc", &profile)];
        let [made] = run_on(&files, &[step], ["made.tif"]).expect("libvips labels it");
        made
    };
    // The colours alone are converted as another test shows to be right.
    let opaque = served(labelled(&[]));
    let (colours, _) = opaque.data().as_chunks::<3>();
    let seen = places(SIZE).zip(colours).flat_map(|((x, y), colour)| {
        let covering = high(alpha_at(x, y));
        colour.map(|sample| over_white(sample, covering))
    });
    let right = raster(SIZE, seen.collect());
    let master = if alpha == MULTIPLIED {
        let file = labelled(&[ALPHA]);
        let step = Step::program(
            "vips",
            &[
                "tiffsave",
                "in.tif",
                "made.tif",
                "--compression",
                "deflate",
                "--premultiply",
            ],
        );
        run(("in.tif", &file), &[step], "made.tif").expect("libvips multiplies it")
    } else {
        labelled(&[ALPHA])
    };
    assert_near("Display P3 with alpha", &served(master), &right, 2);
}

/// The last of two strips of a TIFF of 200 rows is coded as high as the first,
/// 128. libtiff warns of the rows past the image, and drops them.
#[test]
fn a_last_strip_of_jpeg_coded_as_high_as_any_is_served() {
    let whole = saved(
        &Strip::varied(RGB, 8, &[]),
        &["jpeg", "--Q", "95", "--tile-height", "128"],
    );
    let file = retagged(whole, Tag::ImageLength, &[0, 1], &[200, 0]);
    let read = [Step::program("vips", &["rawsave", "in.tif", "samples.raw"])];
    let samples = run((TIFF_INPUT, &file), &read, "samples.raw").expect("libvips reads it");
    assert_eq!(samples.len(), 256 * 200 * 3);
    assert_served("a high last strip", &file, &samples, 0);
}

/// A gray TIFF of 16384×16 pixels in one strip, said to be of `rows`, in a
/// JPEG that ends after its frame header, which gives it so many rows.
fn of_a_high_strip(samples: u16, rows: u16) -> Vec<u8> {
    let [high, low] = rows.to_be_bytes();
    let jpeg = [
        0xFF, 0xD8, 0xFF, 0xC0, 0, 0x0B, 8, high, low, 0x40, 0, 1, 1, 0x11, 0,
    ];
    let strip = Strip {
        compression: CompressionMethod::ModernJPEG,
        size: (0x4000, 16),
        data: jpeg.to_vec(),
        ..Strip::of(
            if samples == 3 { RGB } else { BlackIsZero },
            8,
            &vec![0; samples.into()],
            &[],
        )
    };
    with_a_long(&strip.file(), Tag::RowsPerStrip, 0x4000)
}

/// All its rows are decoded, so they are held to the limit of a chunk: 16384 by
/// 16384 samples are the limit itself, and three times as many are past it. Of
/// the rest, a height between the two is no strip's.
#[rstest]
#[case::at_the_limit(1, 0x4000, None)]
#[case::past_it(3, 0x4000, Some(0x4000))]
#[case::of_the_rows_it_holds(3, 16, None)]
#[case::between(1, 17, Some(17))]
fn a_high_last_strip_is_held_to_the_limit_of_a_chunk(
    #[case] samples: u16,
    #[case] rows: u16,
    #[case] refused: Option<u16>,
) {
    let file = of_a_high_strip(samples, rows);
    let mut tiff =
        TiffPyramid::open(Cursor::new(file), &Engine::default()).expect("no strip is read");
    let answer = tiff
        .decode_region(0, 0, 0, NonZeroU32::MIN, NonZeroU32::MIN)
        .map_err(|err| err.to_string())
        .expect_err("the JPEG has no pixels");
    let fault = refused.map(|own| {
        format!(
            "unsupported master: IFD 0 has strips of 16384\u{d7}16 pixels and in one of them a \
            JPEG of 16384\u{d7}{own}, which is not read \u{2014} export it again from its source"
        )
    });
    if let Some(told) = fault {
        assert_eq!(answer, told);
    } else {
        assert!(answer.starts_with("corrupt master: "), "{answer}");
    }
}

/// The TIFFs with alpha that libtiff puts in JPEG: 256×200 in strips of 64 rows.
const GRAY_ALPHA: &[u8] = include_bytes!("../../../../tests/fixtures/layout_jpeg_gray_alpha.tif");
/// See [`GRAY_ALPHA`].
const GRAY_MULTIPLIED: &[u8] =
    include_bytes!("../../../../tests/fixtures/layout_jpeg_gray_multiplied.tif");
/// See [`GRAY_ALPHA`].
const RGB_ALPHA: &[u8] = include_bytes!("../../../../tests/fixtures/layout_jpeg_rgb_alpha.tif");
/// See [`GRAY_ALPHA`].
const RGB_MULTIPLIED: &[u8] =
    include_bytes!("../../../../tests/fixtures/layout_jpeg_rgb_multiplied.tif");

/// The first 192 rows of the TIFF in strips `file`, in tiles: each is the JPEG
/// of a strip with the tables that all of them share.
fn in_tiles_of_the_same_jpegs(
    file: &[u8],
    color: PhotometricInterpretation,
    alpha: u16,
) -> Vec<u8> {
    let mut decoder = Decoder::new(Cursor::new(file)).expect("it is a TIFF");
    let tables = decoder
        .get_tag_u8_vec(Tag::JPEGTables)
        .expect("they share tables");
    let [starts, lengths] = [Tag::StripOffsets, Tag::StripByteCounts].map(|tag| {
        let numbers = decoder.get_tag_u64_vec(tag).expect("it is in strips");
        numbers
            .into_iter()
            .map(|number| number.to_usize().expect("the file is small"))
            .collect::<Vec<_>>()
    });
    let tiles = starts
        .into_iter()
        .zip(lengths)
        .take(3)
        .map(|(start, length)| {
            let strip = file.iter().skip(start).take(length);
            // Without the end of the one and the start of the other.
            let kept = tables.len().saturating_sub(2);
            tables
                .iter()
                .take(kept)
                .chain(strip.skip(2))
                .copied()
                .collect()
        });
    file_of(&[TiledImage {
        size: (256, 192),
        tile: (256, 64),
        color,
        samples: u16::from(colours_of(color)).saturating_add(1),
        extra: Some(alpha),
        compression: CompressionMethod::ModernJPEG,
        tiles: tiles.collect(),
        ..TiledImage::gray((16, 16), |_, _| 0)
    }])
}

/// libvips reads the strips. It refuses the same JPEGs in tiles, so those are
/// held to the picture it confirms.
#[rstest]
#[case::gray(GRAY_ALPHA, BlackIsZero, ALPHA)]
#[case::gray_multiplied(GRAY_MULTIPLIED, BlackIsZero, MULTIPLIED)]
#[case::rgb(RGB_ALPHA, RGB, ALPHA)]
#[case::rgb_multiplied(RGB_MULTIPLIED, RGB, MULTIPLIED)]
fn alpha_in_a_jpeg_is_laid_over_white(
    #[case] file: &[u8],
    #[case] color: PhotometricInterpretation,
    #[case] alpha: u16,
) {
    let flattened = read_by_vips(file, &OVER_WHITE);
    assert_served("in strips", file, &flattened, 1);
    let of_strips = served(file.to_vec());
    let tiled = in_tiles_of_the_same_jpegs(file, color, alpha);
    let mut right = of_strips.zeroed_like(256, 192).expect("it is small");
    let rect = CopyRect {
        src_x: 0,
        src_y: 0,
        width: 256,
        height: 192,
    };
    right.blit(&of_strips, rect, 0, 0).expect("it is inside");
    assert_same("in tiles", &served(tiled.clone()), &right);
    for (what, stored) in [("strips", file), ("tiles", tiled.as_slice())] {
        assert_regions(what, stored);
    }
}

/// libtiff reads no predictor for Group 4, whose samples of 1 bit none fits
/// either, so the command is enough by itself.
#[test]
fn a_predictor_of_a_fax_is_refused_and_told_the_command() {
    let (bitonal, pixels) = of_few_bits(BlackIsZero, 1);
    let fax = saved(&bitonal, &["ccittfax4", "--bitdepth", "1"]);
    let stated = with_a_tag(&fax, Tag::Predictor, 2);
    let what = "states a Predictor of 2 and is compressed with Fax4, which has none";
    assert_refused(&stated, what);
    copy_of(what, &stated, &pixels);
}

/// 100 of 200 is 127.5 of 255, and 99 of 200 is 126.2. A colour that is more
/// than its alpha, and one of no alpha, are white.
#[test]
fn a_colour_divided_by_its_alpha_is_rounded_to_the_nearest() {
    let stored = [100, 99, 250, 200, 0, 7, 9, 0];
    let (colours, covering) = parted(Samples::Eight(stored.to_vec()), 3, true);
    assert_eq!(colours, Samples::Eight(vec![128, 126, 255, 255, 255, 255]));
    assert_eq!(covering, Samples::Eight(vec![200, 0]));
    let (kept, _) = parted(Samples::Eight(stored.to_vec()), 3, false);
    assert_eq!(kept, Samples::Eight(vec![100, 99, 250, 0, 7, 9]));
}

/// The operation that saves a JPEG XL. It has one thread, so that each run of a
/// test makes its file the same way.
pub(super) const JXLSAVE: [&str; 2] = ["jxlsave", "--vips-concurrency=1"];

/// The image of `strip` as libvips saves it in JPEG XL, with these `options`.
fn as_jpeg_xl(strip: &Strip, options: &[&str]) -> Vec<u8> {
    let step = saving(&[&JXLSAVE, options].concat(), "in.tif", "out.jxl");
    run(("in.tif", &strip.file()), &[step], "out.jxl").expect("libvips saves the image")
}

#[rstest]
fn a_lossless_jpeg_xl_is_served_as_its_picture(
    #[values(BlackIsZero, RGB)] color: PhotometricInterpretation,
    #[values(8, 16)] bits: u16,
) {
    let file = as_jpeg_xl(&Strip::varied(color, bits, &[]), &["--lossless"]);
    let picture = laid_over_white(color, &[]);
    assert_same("the master", &served(file), &picture);
}

#[test]
fn a_jpeg_xl_with_alpha_is_laid_over_white() {
    let file = as_jpeg_xl(&Strip::varied(RGB, 8, &[ALPHA]), &["--lossless"]);
    let picture = laid_over_white(RGB, &[ALPHA]);
    assert_same("the master", &served(file), &picture);
}

#[test]
fn a_region_of_a_jpeg_xl_is_cut_from_the_whole() {
    let file = as_jpeg_xl(&Strip::varied(RGB, 8, &[]), &["--lossless"]);
    let mut master = open_master(
        Cursor::new(file),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the master is served");
    let all = whole(master.as_mut());
    let region = CropRect {
        x: 5,
        y: 3,
        width: nonzero(7),
        height: nonzero(9),
    };
    let mut cut = all.zeroed_like(7, 9).expect("the region is small");
    let rect = CopyRect {
        src_x: 5,
        src_y: 3,
        width: 7,
        height: 9,
    };
    cut.blit(&all, rect, 0, 0).expect("the region is inside");
    let decoded = master
        .decode_crop(region, (region.width, region.height))
        .expect("the region decodes");
    assert_same("the region", &decoded, &cut);
}

#[test]
fn a_jpeg_xl_cut_in_half_is_refused_when_it_is_opened() {
    let mut file = as_jpeg_xl(&Strip::varied(RGB, 8, &[]), &["--lossless"]);
    file.truncate(file.len() / 2);
    assert_eq!(
        refused(&file).to_string(),
        "corrupt master: JPEG XL: the file ends before its picture does"
    );
}

/// A lossy JPEG XL of 2048 by 2048 pixels.
fn large_lossy_jpeg_xl() -> Vec<u8> {
    let steps = [
        Step::program("vips", &["resize", "in.png", "large.v", "4"]),
        Step::program(
            "vips",
            &[
                "extract_area",
                "large.v",
                "square.v",
                "0",
                "0",
                "2048",
                "1536",
            ],
        ),
        Step::program(
            "vips",
            &[
                "embed", "square.v", "whole.v", "0", "0", "2048", "2048", "--extend", "mirror",
            ],
        ),
        saving(
            &[&JXLSAVE[..], &["--effort", "3"]].concat(),
            "whole.v",
            "out.jxl",
        ),
    ];
    let picture = include_bytes!("../../../../tests/fixtures/rgb_plain.png");
    run(("in.png", picture), &steps, "out.jxl").expect("libvips saves the image")
}

/// The first 512 by 512 pixels.
const CORNER: CropRect = CropRect {
    x: 0,
    y: 0,
    width: NonZeroU32::new(512).expect("it is not zero"),
    height: NonZeroU32::new(512).expect("it is not zero"),
};

#[test]
fn a_jpeg_xl_decode_is_held_to_the_ceiling() {
    let file = large_lossy_jpeg_xl();
    // 48 MiB: the corner takes 24, and the whole 97.
    let ceiling = NonZeroU64::from(nonzero(16 << 20_i32));
    let mut master =
        jxl::JxlMaster::new(file.clone(), ceiling, &Engine::default()).expect("the master opens");
    let all = CropRect {
        x: 0,
        y: 0,
        width: nonzero(2048),
        height: nonzero(2048),
    };
    let err = master
        .decode_crop(all, (all.width, all.height))
        .expect_err("the whole takes too much");
    assert_eq!(
        err.to_string(),
        "limit exceeded: decoding this JPEG XL takes more memory than the whole-decode ceiling of \
        16777216 pixels stands for; masters this large must be pyramidal \u{2014} make a pyramid \
        from its source"
    );
    let size = (CORNER.width, CORNER.height);
    let corner = master.decode_crop(CORNER, size).expect("the corner fits");

    let mut by_default = open_master(
        Cursor::new(file),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the master opens");
    let same = by_default.decode_crop(CORNER, size).expect("it is served");
    assert_same("the corner", &corner, &same);
    assert_eq!(whole(by_default.as_mut()).width(), 2048);
}

#[rstest]
#[case(BlackIsZero, 8, &[])]
#[case(RGB, 8, &[])]
#[case(RGB, 16, &[])]
#[case(RGB, 8, &[ALPHA])]
#[case(RGB, 16, &[ALPHA])]
fn the_command_for_a_jpeg_xl_keeps_its_pixels(
    #[case] color: PhotometricInterpretation,
    #[case] bits: u16,
    #[case] extra: &[u16],
) {
    let small = as_jpeg_xl(&Strip::varied(color, bits, extra), &["--lossless"]);
    let enlarge = [
        Step::program("vips", &["replicate", "in.jxl", "large.v", "8", "8"]),
        saving(
            &[&JXLSAVE[..], &["--lossless", "--effort", "1"]].concat(),
            "large.v",
            "out.jxl",
        ),
    ];
    let file = run(("in.jxl", &small), &enlarge, "out.jxl").expect("libvips saves the image");
    let mut master = open_master(
        Cursor::new(file.clone()),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the master is served");
    let advice = advice_of(master.as_ref());
    let pixels = whole(master.as_mut());
    remedied("the master", &file, &advice.remedy, &Held::Whole(&pixels));
    let on_windows = advice.remedy.told(true);
    let needs = if on_windows.contains(", then: ") {
        " \u{2014} these commands need libvips' `all` build"
    } else {
        " \u{2014} this command needs libvips' `all` build"
    };
    assert!(on_windows.ends_with(needs), "{on_windows}");
}

#[test]
fn two_decodes_of_one_jpeg_xl_do_not_share_a_limit() {
    let file = large_lossy_jpeg_xl();
    // 120 MiB: the whole takes 97.
    let ceiling = NonZeroU64::from(nonzero(40 << 20_i32));
    let together = Barrier::new(2);
    thread::scope(|threads| {
        for _ in 0_i32..2_i32 {
            threads.spawn(|| {
                let mut master = jxl::JxlMaster::new(file.clone(), ceiling, &Engine::default())
                    .expect("the master opens");
                together.wait();
                assert_eq!(whole(&mut master).width(), 2048);
            });
        }
    });
}

#[test]
fn a_jpeg_xl_decode_counts_its_extra_channel() {
    let picture = include_bytes!("../../../../tests/fixtures/rgb_plain.png");
    let saved = |steps: &[Step]| {
        run(("in.png", picture), steps, "out.jxl").expect("libvips saves the image")
    };
    let lossless = [&JXLSAVE[..], &["--lossless"]].concat();
    let plain = saved(&[saving(&lossless, "in.png", "out.jxl")]);
    let with_alpha = saved(&[
        Step::program("vips", &["bandjoin_const", "in.png", "alpha.v", "100"]),
        saving(&lossless, "alpha.v", "out.jxl"),
    ]);
    // 14 bytes for each of its 512 by 384 pixels: the colours take 12, and
    // alpha 4 beside them.
    let ceiling = NonZeroU64::from(nonzero(917_504));
    let all = CropRect {
        x: 0,
        y: 0,
        width: nonzero(512),
        height: nonzero(384),
    };
    let under_it = |file: &[u8]| {
        jxl::JxlMaster::new(file.to_vec(), ceiling, &Engine::default())
            .expect("the master opens")
            .decode_crop(all, (all.width, all.height))
    };
    let colours = under_it(&plain).expect("the colours fit");
    assert_same("the colours", &colours, &served(plain));
    let err = under_it(&with_alpha).expect_err("alpha is too much");
    assert!(err.to_string().starts_with("limit exceeded: "), "{err}");
    assert_eq!(served(with_alpha).width(), 512);
}

#[rstest]
fn a_lossy_jpeg_xl_is_as_libvips_decodes_it(
    #[values(BlackIsZero, RGB)] color: PhotometricInterpretation,
) {
    let file = as_jpeg_xl(&Strip::varied(color, 8, &[]), &[]);
    let right = decoded_by_vips(SIZE, "in.jxl", &file);
    assert_near("a lossy JPEG XL", &served(file), &right, 1);
}

/// The decoder has 3.88 for each sample of this one: the nearest is 4, and the
/// high byte of it at 16 bits is 3.
#[test]
fn a_lossy_jpeg_xl_of_8_bits_is_rounded_and_not_cut() {
    let steps = [
        Step::program("vips", &["black", "black.v", "64", "64", "--bands", "3"]),
        Step::program("vips", &["linear", "black.v", "four.v", "1", "4"]),
        Step::program("vips", &["cast", "four.v", "flat.v", "uchar"]),
        Step::program(
            "vips",
            &["copy", "flat.v", "picture.v", "--interpretation", "srgb"],
        ),
        saving(&JXLSAVE, "picture.v", "out.jxl"),
    ];
    let file = run(("in.png", KNOWN), &steps, "out.jxl").expect("libvips saves the image");
    assert_same(
        "the master",
        &served(file),
        &raster((64, 64), vec![4; 64 * 64 * 3]),
    );
}

/// [`KNOWN`] in Display P3 at `depth`, as libvips saves it in JPEG XL with these
/// `options`.
pub(super) fn p3_in_jpeg_xl(depth: u8, options: &[&str]) -> Vec<u8> {
    let labelled = exported("made.tif", IN_TILES, "p3", depth);
    let step = saving(&[&JXLSAVE, options].concat(), "made.tif", "out.jxl");
    run(("made.tif", &labelled), &[step], "out.jxl").expect("libvips saves the image")
}

/// A file of the format's conformance suite, in inks and with alpha, whose
/// profile is of the press it is for. libvips opens it and does not decode it, so
/// what is right is a TIFF of the same inks: the tests hold that to libvips.
#[test]
fn a_jpeg_xl_in_inks_is_served_as_a_tiff_of_the_same_inks() {
    let file = include_bytes!("../../../../vendor/jxl-conformance/testcases/cmyk_layers/input.jxl");
    let stored = jxl::stored_samples(file, None).expect("the samples are read");
    assert_eq!(stored.shape, [512, 512, 5]);
    // What each ink leaves of white, of black too, and then the alpha.
    let inks_and_alpha = stored.samples.as_chunks().0.iter().flat_map(
        |&[cyan, magenta, yellow, black, alpha]: &[f32; 5]| {
            [1.0 - cyan, 1.0 - magenta, 1.0 - yellow, 1.0 - black, alpha]
        },
    );
    let strip = Strip {
        size: (512, 512),
        data: inks_and_alpha
            .map(|part| (part * 255.0).round().to_u8().expect("it is a part of 255"))
            .collect(),
        ..Strip::of(CMYK, 8, &[0; 5], &[ALPHA])
    };
    let profile = stored.profile.expect("the file has a profile");
    let right = served(labelled(&strip.file(), &profile));
    assert_same("the master", &served(file.to_vec()), &right);
}

/// Two files of the same suite, lossy ones that name a profile which the decoder
/// has no other words for. Without one asked for, their samples are the light
/// that sRGB's curve makes what is served of.
#[rstest]
#[case::gray(include_bytes!(
    "../../../../vendor/jxl-conformance/testcases/grayscale/input.jxl"
))]
#[case::rgb(include_bytes!(
    "../../../../vendor/jxl-conformance/testcases/patches/input.jxl"
))]
fn the_own_colours_of_a_lossy_jpeg_xl_with_a_profile_are_light(#[case] file: &[u8]) {
    let stored = jxl::stored_samples(file, None).expect("the samples are read");
    let picture = served(file.to_vec());
    let [_, _, channels] = stored.shape;
    let colours = picture.layout().channels();
    let pixels = stored.samples.chunks(channels);
    for (light, seen) in pixels.zip(picture.data().chunks(colours)) {
        // One beside an alpha is laid over white, and every pixel here is opaque.
        for (part, level) in light.iter().take(colours).zip(seen) {
            let clipped = part.clamp(0.0, 1.0);
            let curved = if clipped <= 0.003_130_8 {
                12.92 * clipped
            } else {
                1.055_f32.mul_add(clipped.powf(1.0 / 2.4), -0.055)
            };
            let apart = curved.mul_add(255.0, -f32::from(*level)).abs();
            assert!(apart < 1.0, "{part} is served as {level}");
        }
    }
}

/// At 16 bits the picture it was made from is what is right. Samples of 8 bits
/// in Display P3 do not hold it, and libvips is the reference.
#[rstest]
fn a_lossless_jpeg_xl_is_served_in_the_colours_its_profile_states(#[values(8, 16)] depth: u8) {
    let file = p3_in_jpeg_xl(depth, &["--lossless"]);
    let (right, most) = if depth == 16 {
        (served(KNOWN.to_vec()), 2)
    } else {
        converted_by_vips(("in.jxl", &file), Model::Rgb, false)
    };
    assert_near("a JPEG XL", &served(file.clone()), &right, most);
    assert_eq!(said_of(&file), (Some("sP3C".to_owned()), Vec::new()));
}

/// The two decoders are a step apart in Display P3, which at the edge of sRGB is
/// several of its red, so the mean is what is held.
#[test]
fn a_lossy_jpeg_xl_in_other_colours_is_served_as_srgb() {
    let file = p3_in_jpeg_xl(8, &[]);
    let (right, _) = converted_by_vips(("in.jxl", &file), Model::Rgb, false);
    let made = served(file);
    let apart = made.data().iter().zip(right.data());
    let sum: u64 = apart
        .map(|(one, other)| u64::from(one.abs_diff(*other)))
        .sum();
    let samples = u64::try_from(right.data().len()).expect("it is small");
    assert_eq!(made.data().len(), right.data().len());
    assert!(sum < samples, "{sum} over {samples} samples");
}

/// A lossless JPEG XL of 16 bits whose colours are multiplied by their alpha:
/// one that libvips saves, which says they are not, with that bit changed.
pub(super) fn of_multiplied_colours() -> Vec<u8> {
    let mut file = as_jpeg_xl(&Strip::varied(RGB, 16, &[ALPHA]), &["--lossless"]);
    let start = file.windows(2).position(|pair| pair == b"\xFF\x0A");
    let flag = file
        .get_mut(start.expect("it has a codestream")..)
        .and_then(|stream| stream.get_mut(6))
        .expect("it has a header");
    *flag ^= 0x80;
    file
}

#[test]
fn a_jpeg_xl_of_multiplied_colours_is_laid_over_white() {
    let seen = places(SIZE).flat_map(|place| {
        let bytes: Vec<_> = pixel(RGB, &[ALPHA], place).into_iter().map(high).collect();
        let (alpha, colours) = bytes.split_last().expect("it has samples");
        let bare = u8::MAX.wrapping_sub(*alpha);
        colours
            .iter()
            .map(|colour| colour.saturating_add(bare))
            .collect::<Vec<_>>()
    });
    let picture = raster(SIZE, seen.collect());
    assert_same("the master", &served(of_multiplied_colours()), &picture);
}

/// A lossless JPEG XL of two frames, [`KNOWN`] and its negative, which says that
/// it is stored turned so: one that libvips saves, which says it is not, with
/// the three bits that hold the number less one changed.
fn animated_and_turned(orientation: u8) -> Vec<u8> {
    let steps = [
        Step::program("vips", &["invert", "in.png", "next.v"]),
        Step::program("vips", &["join", "in.png", "next.v", "both.v", "vertical"]),
        saving(
            &[&JXLSAVE[..], &["--lossless", "--page-height", "384"]].concat(),
            "both.v",
            "out.jxl",
        ),
    ];
    let mut file = run(("in.png", KNOWN), &steps, "out.jxl").expect("libvips saves the image");
    let start = file.windows(2).position(|pair| pair == b"\xFF\x0A");
    let field = file
        .get_mut(start.expect("it has a codestream")..)
        .and_then(|stream| stream.get_mut(4))
        .expect("it has a header");
    *field |= orientation.wrapping_sub(1) << 1_i32;
    file
}

#[test]
fn an_animated_jpeg_xl_is_its_first_frame() {
    let file = animated_and_turned(1);
    assert_same("the master", &served(file), &served(KNOWN.to_vec()));
}

#[rstest]
fn a_jpeg_xl_stored_turned_is_served_as_viewed(#[values(2, 3, 4, 5, 6, 7, 8)] orientation: u8) {
    let file = animated_and_turned(orientation);
    let size = if orientation < 5 {
        (512, 384)
    } else {
        (384, 512)
    };
    let viewed = decoded_by_vips(size, "in.jxl", &file);
    assert_same("the master", &served(file.clone()), &viewed);

    let mut master = open_master(
        Cursor::new(file),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the master is served");
    let region = CropRect {
        x: 40,
        y: 20,
        width: nonzero(30),
        height: nonzero(50),
    };
    let mut cut = viewed.zeroed_like(30, 50).expect("the region is small");
    let rect = CopyRect {
        src_x: 40,
        src_y: 20,
        width: 30,
        height: 50,
    };
    cut.blit(&viewed, rect, 0, 0).expect("the region is inside");
    let decoded = master
        .decode_crop(region, (region.width, region.height))
        .expect("the region decodes");
    assert_same("a region", &decoded, &cut);
}

/// A BMP of 4×2 pixels of 8 bits, whose palette is of black and of the gray 9,
/// and whose pixels are `coded` in run lengths, or in none.
fn small_bmp(is_in_runs: bool, coded: &[u8]) -> Vec<u8> {
    [
        b"BM\0\0\0\0\0\0\0\0\x3E\0\0\0",
        b"\x28\0\0\0\x04\0\0\0\x02\0\0\0\x01\0\x08\0".as_slice(),
        &[is_in_runs.into(), 0, 0, 0],
        &[0; 12],
        b"\x02\0\0\0\0\0\0\0",
        b"\0\0\0\0\x09\x09\x09\0",
        coded,
    ]
    .concat()
}

/// The same file with `bytes` in place of those at `at`.
fn with_bytes(mut file: Vec<u8>, at: usize, bytes: &[u8]) -> Vec<u8> {
    file.get_mut(at..)
        .and_then(|rest| rest.get_mut(..bytes.len()))
        .expect("the file has them")
        .copy_from_slice(bytes);
    file
}

/// What is said of a `file` that is refused when it is opened, or else when it is
/// decoded.
fn words_of_the_refusal(file: Vec<u8>) -> String {
    open_master(
        Cursor::new(file),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .and_then(|mut master| {
        let (width, height) = master.dimensions();
        let all = CropRect {
            x: 0,
            y: 0,
            width,
            height,
        };
        master.decode_crop(all, (width, height))
    })
    .expect_err("it is refused")
    .to_string()
}

/// The pixels of [`small_bmp`], the bottom row first: each is sound as it is.
const PLAIN: [u8; 8] = [0, 1, 0, 1, 1, 1, 0, 0];

#[rstest]
#[case::planes(26, &[2, 0], "BMP headers: they say 2 planes, where a BMP has one")]
#[case::a_palette(46, &[3], "BMP headers: they say a palette of 3 colours in 8 bytes")]
#[case::a_width(18, &[0xFC, 0xFF, 0xFF, 0xFF], "BMP headers: they say a width of -4")]
#[case::the_length(2, &[71], "BMP decode: the file ends before its image data does")]
#[case::the_pixels(34, &[9], "BMP decode: the file ends before its image data does")]
fn a_bmp_whose_headers_say_what_cannot_be_is_corrupt(
    #[case] at: usize,
    #[case] bytes: &[u8],
    #[case] why: &str,
) {
    let file = with_bytes(small_bmp(false, &PLAIN), at, bytes);
    assert_eq!(words_of_the_refusal(file), format!("corrupt master: {why}"));
}

/// Lengths that are those of the file, and a height that puts the top row first.
#[test]
fn a_bmp_whose_headers_say_what_is_so_is_served() {
    let sound = with_bytes(with_bytes(small_bmp(false, &PLAIN), 2, &[70]), 34, &[8]);
    let gray = |rows: [u8; 8]| rows.map(|index| [index.saturating_mul(9); 3]).concat();
    assert_eq!(served(sound.clone()).data(), gray([1, 1, 0, 0, 0, 1, 0, 1]));
    let from_the_top = with_bytes(sound, 22, &[0xFE, 0xFF, 0xFF, 0xFF]);
    assert_eq!(served(from_the_top).data(), gray(PLAIN));
}

#[test]
fn a_bmp_in_run_lengths_from_the_top_row_down_is_corrupt() {
    let file = small_bmp(true, &[4, 1, 0, 0, 4, 0, 0, 1]);
    assert_eq!(served(file.clone()).data().first(), Some(&0));
    assert_eq!(
        words_of_the_refusal(with_bytes(file, 22, &[0xFE, 0xFF, 0xFF, 0xFF])),
        "corrupt master: BMP headers: they say run lengths from the top row down, which only \
         pixels that are not coded may be"
    );
}

/// Each picture is the indices of its pixels from the bottom row up. A pixel that
/// is skipped is of the first colour.
#[rstest]
#[case::runs(&[4, 1, 0, 0, 3, 0, 1, 1, 0, 1], [1, 1, 1, 1, 0, 0, 0, 1])]
#[case::as_they_are(&[0, 3, 1, 0, 1, 0, 1, 1, 0, 0, 0, 4, 0, 1, 1, 0, 0, 1], [1, 0, 1, 1, 0, 1, 1, 0])]
#[case::a_move(&[0, 2, 2, 1, 2, 1, 0, 1], [0, 0, 0, 0, 0, 0, 1, 1])]
#[case::a_move_to_the_corner(&[4, 1, 0, 2, 0, 1, 0, 1], [1, 1, 1, 1, 0, 0, 0, 0])]
fn a_bmp_in_run_lengths_is_served(#[case] codes: &[u8], #[case] rows: [u8; 8]) {
    let (bottom, top) = rows.split_at(4);
    let expected: Vec<_> = [top, bottom]
        .concat()
        .iter()
        .flat_map(|index| [index.saturating_mul(9); 3])
        .collect();
    assert_eq!(served(small_bmp(true, codes)).data(), expected);
}

#[rstest]
#[case::a_run_past_the_side(&[5, 1, 0, 1])]
#[case::indices_past_the_side(&[2, 1, 0, 3, 1, 1, 1, 0, 0, 1])]
#[case::a_move_past_the_side(&[0, 2, 5, 0, 0, 1])]
#[case::a_move_past_the_top(&[0, 2, 0, 2, 0, 1])]
#[case::a_run_past_the_top(&[4, 1, 0, 0, 4, 1, 0, 0, 1, 1, 0, 1])]
fn a_bmp_whose_run_lengths_go_outside_it_is_corrupt(#[case] codes: &[u8]) {
    assert_eq!(
        words_of_the_refusal(small_bmp(true, codes)),
        "corrupt master: BMP decode: its run lengths go outside the picture"
    );
}

#[test]
fn a_bmp_whose_run_lengths_end_too_soon_is_corrupt() {
    for codes in [&[4, 1][..], &[4, 1, 0, 2], &[4, 1, 0, 0, 0, 4, 1]] {
        let said = words_of_the_refusal(small_bmp(true, codes));
        assert!(
            said.starts_with("corrupt master: BMP decode: "),
            "{codes:?}: {said}"
        );
    }
}

/// The same file with two pixels to a byte, in run lengths or in rows of eight.
fn in_nibbles(is_in_runs: bool, coded: &[u8]) -> Vec<u8> {
    let file = with_bytes(small_bmp(is_in_runs, coded), 28, &[4]);
    if is_in_runs {
        with_bytes(file, 30, &[2])
    } else {
        with_bytes(file, 18, &[8])
    }
}

/// A BMP of 4×2 pixels of 8 bits whose header is one of OS/2's short ones, of 12 or
/// of 16 bytes, which has no number of colours. The palette has two, and a pixel
/// is of the third.
fn of_a_short_header(length: u8) -> Vec<u8> {
    let (sides, entry): (&[u8], usize) = if length == 12 {
        (&[4, 0, 2, 0], 3)
    } else {
        (&[4, 0, 0, 0, 2, 0, 0, 0], 4)
    };
    let palette = vec![0; entry.saturating_mul(2)];
    let headers = length.saturating_add(14);
    let pixels_at = usize::from(headers).saturating_add(palette.len());
    [
        b"BM\0\0\0\0\0\0\0\0".as_slice(),
        &u32::try_from(pixels_at).expect("it is short").to_le_bytes(),
        &[length, 0, 0, 0],
        sides,
        &[1, 0, 8, 0],
        &palette,
        &[0, 1, 0, 1, 1, 1, 0, 2],
    ]
    .concat()
}

/// The palette has two colours, whether the header says so or not.
#[rstest]
#[case::in_rows(small_bmp(false, &[0, 1, 0, 1, 1, 1, 0, 2]), "2")]
#[case::of_a_palette_that_fills_its_room(
    with_bytes(small_bmp(false, &[0, 1, 0, 1, 1, 1, 0, 2]), 46, &[0]),
    "2"
)]
#[case::in_runs(small_bmp(true, &[4, 7, 0, 1]), "7")]
#[case::of_the_oldest_header(of_a_short_header(12), "2")]
#[case::of_a_header_of_16_bytes(of_a_short_header(16), "2")]
#[case::two_to_a_byte(in_nibbles(false, &[0x01, 0x10, 0, 0, 0, 0, 0, 0x03]), "3")]
#[case::two_to_a_byte_in_runs(in_nibbles(true, &[4, 0x15, 0, 1]), "5")]
fn a_bmp_with_a_pixel_of_no_colour_of_its_palette_is_corrupt(
    #[case] file: Vec<u8>,
    #[case] index: &str,
) {
    assert_eq!(
        words_of_the_refusal(file),
        format!(
            "corrupt master: BMP decode: a pixel has the colour numbered {index} of a palette of 2"
        )
    );
}

/// The second index of a run of one is of no pixel.
#[test]
fn a_bmp_whose_unused_bits_are_of_no_colour_is_served() {
    let picture = served(in_nibbles(true, &[1, 0x15, 0, 1]));
    assert_eq!(
        picture.data().get(12..18),
        Some([9, 9, 9, 0, 0, 0].as_slice())
    );
}

/// A BMP of one pixel of 16 bits, with these masks for its colours.
fn masked_bmp(masks: [u32; 3]) -> Vec<u8> {
    [
        b"BM\0\0\0\0\0\0\0\0\x42\0\0\0".as_slice(),
        b"\x28\0\0\0\x01\0\0\0\x01\0\0\0\x01\0\x10\0\x03\0\0\0",
        &[0; 20],
        &masks.map(u32::to_le_bytes).concat(),
        b"\xE0\xFF\0\0",
    ]
    .concat()
}

#[test]
fn a_bmp_with_a_colour_of_no_bits_is_corrupt() {
    assert_eq!(
        served(masked_bmp([0xF800, 0x07E0, 0x1F])).data(),
        [255, 255, 0]
    );
    for masks in [[0, 0x07E0, 0x1F], [0xF800, 0, 0x1F], [0xF800, 0x07E0, 0]] {
        assert_eq!(
            words_of_the_refusal(masked_bmp(masks)),
            "corrupt master: BMP headers: they say a mask of no bits for a colour"
        );
    }
}

#[test]
fn a_bmp_in_huffman_coding_is_refused_by_name() {
    let said = words_of_the_refusal(
        include_bytes!("../../../../vendor/bmpsuite/q/pal1huffmsb.bmp").to_vec(),
    );
    assert!(
        said.starts_with(
            "unsupported master: a BMP in Huffman coding, which the BMP decoder takes for pixels"
        ),
        "{said}"
    );
}

/// A BMP that says it is of 512×384 pixels and that they are this `held` file, of
/// the kind numbered `compression`.
fn holding(compression: u8, held: &[u8]) -> Vec<u8> {
    let length = u32::try_from(held.len()).expect("it is short");
    [
        b"BM\0\0\0\0\0\0\0\0\x36\0\0\0".as_slice(),
        b"\x28\0\0\0\0\x02\0\0\x80\x01\0\0\x01\0\0\0",
        &[compression, 0, 0, 0],
        &length.to_le_bytes(),
        &[0; 16],
        held,
    ]
    .concat()
}

#[test]
fn a_bmp_that_holds_a_jpeg_or_a_png_is_that_picture() {
    let files: [(u8, &[u8]); 2] = [
        (
            4,
            include_bytes!("../../../../tests/fixtures/rgb_plain.jpg"),
        ),
        (
            5,
            include_bytes!("../../../../tests/fixtures/rgb_plain.png"),
        ),
    ];
    for (compression, held) in files {
        // The fixture that is a JPEG is larger than the PNG.
        let picture = served(held.to_vec());
        let sides = [picture.width(), picture.height()]
            .map(u32::to_le_bytes)
            .concat();
        let file = with_bytes(holding(compression, held), 18, &sides);
        assert_same("the picture", &served(file.clone()), &picture);
        assert_eq!(
            simple::stored_samples_of_a_bmp(&file).expect("it decodes"),
            picture.data()
        );

        assert_eq!(
            words_of_the_refusal(with_bytes(file.clone(), 18, &[7])),
            "corrupt master: BMP headers: the picture that it holds is not of the size they say"
        );
        let (cut, _) = file.split_at(file.len().saturating_sub(1));
        assert_eq!(
            words_of_the_refusal(cut.to_vec()),
            "corrupt master: BMP decode: the file ends before its image data does"
        );
    }
}

/// What is said of a held file never names a file that the operator has not got.
#[test]
fn a_bmp_whose_held_file_is_refused_is_told_of_as_a_bmp() {
    let held = include_bytes!("../../../../tests/fixtures/rgb_plain.jpg");
    let ceiling = NonZeroU64::MIN;
    let too_large = open_master(Cursor::new(holding(4, held)), ceiling, &Engine::default())
        .err()
        .expect("it has more than one pixel")
        .to_string();
    let deep = with_bytes(
        held.to_vec(),
        held.array_windows()
            .position(|pair| pair == b"\xFF\xC0")
            .expect("it has a frame"),
        b"\xFF\xC5",
    );
    for said in [too_large, words_of_the_refusal(holding(4, &deep))] {
        assert!(
            said.contains("in.bmp") && !said.contains("in.jpg"),
            "{said}"
        );
    }
    assert!(words_of_the_refusal(holding(5, b"none")).starts_with("corrupt master: PNG"));
}

/// Three samples to a pixel, or four where a mask says which bits are alpha.
#[test]
fn the_stored_samples_of_a_bmp() {
    let stored = |file: &[u8]| simple::stored_samples_of_a_bmp(file).expect("it decodes");
    assert_eq!(
        stored(&small_bmp(false, &PLAIN)),
        [1, 1, 0, 0, 0, 1, 0, 1]
            .map(|index: u8| [index.saturating_mul(9); 3])
            .concat()
    );
    let samples = stored(include_bytes!("../../../../vendor/bmpsuite/q/rgba32-1.bmp"));
    assert_eq!(samples.len(), 127 * 64 * 4);
    assert_eq!(samples.first_chunk(), Some(&[255, 0, 0, 255]));
    let failure = simple::stored_samples_of_a_bmp(b"BM").expect_err("it has no header");
    assert_eq!(
        failure.to_string(),
        "corrupt master: BMP headers: the file ends in them"
    );
}

/// A BMP of one row of pixels of so many `bits`, which are these `words`, whose
/// header is of 40 bytes where `masks` are three, and of 108 where they are four.
/// With none it states no masks.
fn bmp_of_words(bits: u8, masks: &[u32], words: &[u32]) -> Vec<u8> {
    let (header, pixels_at, further) = match masks.len() {
        0 => (40_u8, 54_u8, 0),
        3 => (40, 66, 0),
        // The colour space that such a header ends in.
        _ => (108, 122, 52),
    };
    let bytes = usize::from(bits / 8);
    let mut row: Vec<_> = words
        .iter()
        .flat_map(|word| word.to_le_bytes().into_iter().take(bytes))
        .collect();
    row.resize(row.len().next_multiple_of(4), 0xFF);
    [
        b"BM\0\0\0\0\0\0\0\0".as_slice(),
        &[pixels_at, 0, 0, 0, header, 0, 0, 0],
        &u32::try_from(words.len())
            .expect("they are few")
            .to_le_bytes(),
        &[1, 0, 0, 0, 1, 0, bits, 0],
        &[if masks.is_empty() { 0 } else { 3 }, 0, 0, 0],
        &[0; 20],
        &masks
            .iter()
            .flat_map(|mask| mask.to_le_bytes())
            .collect::<Vec<_>>(),
        &vec![0; further],
        &row,
    ]
    .concat()
}

/// A sample of other than 8 bits is `value × 255 / largest`, rounded. Three
/// pixels of 16 bits end their row in padding.
#[rstest]
#[case::five_bits(
    bmp_of_words(16, &[], &[3, 0x0C00, 0xFFFF]),
    &[0, 0, 25, 25, 0, 0, 255, 255, 255]
)]
#[case::six_bits(
    bmp_of_words(16, &[0xF800, 0x07E0, 0x001F], &[0x00E0, 0x00C0]),
    &[0, 28, 0, 255, 0, 24, 0, 255]
)]
#[case::one_two_and_nine_bits(
    bmp_of_words(16, &[0x0800, 0x01FF, 0x0600], &[0x0A33]),
    &[255, 25, 85, 255]
)]
#[case::eight_bits(
    bmp_of_words(32, &[0xFF00_0000, 0x0000_FF00, 0x0000_00FF], &[0x0109_020B]),
    &[1, 2, 11, 255]
)]
#[case::every_bit(
    bmp_of_words(32, &[u32::MAX, u32::MAX, u32::MAX], &[0x8080_8080]),
    &[128, 128, 128, 255]
)]
#[case::with_alpha(
    bmp_of_words(16, &[0x0F00, 0x00F0, 0x000F, 0xF000], &[0x4321]),
    &[51, 34, 17, 68]
)]
fn the_stored_samples_of_a_bmp_with_masks(#[case] file: Vec<u8>, #[case] expected: &[u8]) {
    assert_eq!(
        simple::stored_samples_of_a_bmp(&file).expect("it decodes"),
        expected
    );
    let mut cut = file;
    // What pads the row is no part of the picture.
    cut.truncate(cut.len().saturating_sub(3));
    assert_eq!(
        simple::stored_samples_of_a_bmp(&cut).map_err(|err| err.to_string()),
        Err("corrupt master: BMP decode: the file ends before its image data does".to_owned())
    );
}

#[test]
fn a_bmp_with_masks_is_stored_from_the_bottom_row_unless_it_says_not() {
    let two_rows = with_bytes(bmp_of_words(16, &[], &[1, 2, 3, 4]), 18, &[2, 0, 0, 0, 2]);
    let blue = |file: &[u8]| -> Vec<u8> {
        simple::stored_samples_of_a_bmp(file)
            .expect("it decodes")
            .into_iter()
            .skip(2)
            .step_by(3)
            .collect()
    };
    assert_eq!(blue(&two_rows), [25, 33, 8, 16]);
    let from_the_top = with_bytes(two_rows, 22, &[0xFE, 0xFF, 0xFF, 0xFF]);
    assert_eq!(blue(&from_the_top), [8, 16, 25, 33]);
}

/// The shortest header with a mask for alpha is of 56 bytes.
#[test]
fn the_alpha_of_a_bmp_with_a_header_of_56_bytes_is_read() {
    let stored = |file: &[u8]| simple::stored_samples_of_a_bmp(file).expect("it decodes");
    let shortest = stored(include_bytes!(
        "../../../../vendor/bmpsuite/q/rgba32h56.bmp"
    ));
    let longest = stored(include_bytes!("../../../../vendor/bmpsuite/q/rgba32-2.bmp"));
    assert!(shortest == longest);
    assert!(shortest.iter().skip(3).step_by(4).any(|alpha| *alpha == 0));
}

/// A side of nothing is the decoder's to refuse, and no negative one.
#[rstest]
#[case::no_width(18, "Width is zero")]
#[case::no_height(22, "Height is zero")]
fn a_bmp_of_no_pixels_is_refused_in_the_decoders_words(#[case] side: usize, #[case] why: &str) {
    for file in [small_bmp(false, &PLAIN), small_bmp(true, &[0, 1])] {
        let said = words_of_the_refusal(with_bytes(file, side, &[0]));
        assert!(said.contains(why), "{said}");
    }
}

/// OS/2 gives its run lengths of 24 bits the number that Windows gives a JPEG.
#[test]
fn a_bmp_in_run_lengths_of_24_bits_is_not_taken_for_a_held_jpeg() {
    let said = words_of_the_refusal(
        include_bytes!("../../../../vendor/bmpsuite/q/rgb24rle24.bmp").to_vec(),
    );
    assert!(
        said.starts_with("unsupported master: a BMP that is not read: "),
        "{said}"
    );
}

/// What `zune-bmp` makes of a `file` by itself, or nothing where it refuses it.
fn by_zune_bmp(file: &[u8]) -> Option<Vec<u8>> {
    zune_bmp::BmpDecoder::new(Cursor::new(file)).decode().ok()
}

/// The faults of `zune-bmp` that this server works around, by their rows of
/// iiif-server#423. One that is gone is red here: its workaround goes with it.
#[test]
fn zune_bmp_still_repeats_the_bits_of_a_sample() {
    let file = bmp_of_words(16, &[], &[3, 0]);
    assert_eq!(by_zune_bmp(&file), Some(vec![0, 0, 24, 0, 0, 0]));
}

#[test]
fn zune_bmp_still_takes_huffman_codes_for_pixels() {
    let coded = include_bytes!("../../../../vendor/bmpsuite/q/pal1huffmsb.bmp");
    let picture = by_zune_bmp(include_bytes!("../../../../vendor/bmpsuite/g/pal1.bmp"));
    let made = by_zune_bmp(coded);
    assert!(made.is_some() && made != picture);
}

#[rstest]
#[case::planes(include_bytes!("../../../../vendor/bmpsuite/b/badplanes.bmp"))]
#[case::a_palette(include_bytes!("../../../../vendor/bmpsuite/b/badpalettesize.bmp"))]
#[case::a_colour(include_bytes!("../../../../vendor/bmpsuite/b/pal8badindex.bmp"))]
#[case::runs_from_the_top(include_bytes!("../../../../vendor/bmpsuite/b/rletopdown.bmp"))]
#[case::runs(include_bytes!("../../../../vendor/bmpsuite/b/badrle4bis.bmp"))]
fn zune_bmp_still_makes_a_picture_of_a_broken_file(#[case] file: &[u8]) {
    assert!(by_zune_bmp(file).is_some());
}
