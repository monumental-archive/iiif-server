// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What a JP2 master decides from its header: the decoder's output, the
//! resolution level a request is decoded at, and its advice.

use core::iter;
use std::{fs, thread};

use super::*;
use crate::{
    codec::tests::{advice_of, remedied, remedy_of, whole},
    encode::encode,
    grammar::Format,
    image::Picture,
};

/// The committed JP2 master: 1024×768 RGB in 512 px tiles, at four
/// resolution levels.
const PYRAMID: &[u8] = include_bytes!("../../../../../tests/fixtures/rgb_pyramid.jp2");

/// The ladder of an image of this `size`, its first pixel at `origin`, whose
/// codestream has so many `resolution_levels`, each read right.
fn ladder_of(origin: (u32, u32), size: (u32, u32), resolution_levels: u8) -> Ladder {
    Ladder::on_grid(origin, size, halvings(resolution_levels))
}

/// # Errors
///
/// The fixture does not open.
fn pyramid() -> Result<Jp2Master, CodecError> {
    Jp2Master::new(PYRAMID.to_vec())
}

#[test]
fn a_crop_is_decoded_at_the_deepest_level_with_enough_detail() {
    let mut master = pyramid().expect("the master opens");
    let crop = CropRect {
        x: 512,
        y: 256,
        width: 256,
        height: 128,
    };
    for (output, size) in [
        ((256, 128), (256, 128)),
        // A pixel wider or higher than the level before the last holds.
        ((129, 64), (256, 128)),
        ((128, 65), (256, 128)),
        ((128, 64), (128, 64)),
        ((65, 32), (128, 64)),
        ((64, 32), (64, 32)),
        ((32, 16), (32, 16)),
        // The codestream has no fifth level.
        ((1, 1), (32, 16)),
    ] {
        let raster = master.decode_crop(crop, output).expect("the crop decodes");
        assert_eq!((raster.width(), raster.height()), size, "output {output:?}");
    }
}

#[test]
fn a_ladder_of_33_levels_ends_where_the_image_is_one_pixel() {
    // The master's codestream, its header rewritten to declare the most
    // decompositions there can be: 32, with a step size for each of their
    // 97 subbands (COD and QCD, ITU-T T.800 A.6.1 and A.6.4).
    let after = |marker: [u8; 2]| {
        let start = PYRAMID.array_windows().position(|pair| *pair == marker);
        PYRAMID.get(start?..)?.strip_prefix(&marker)
    };
    let bytes = [
        &[0xFF, 0x4F, 0xFF, 0x51],
        after([0xFF, 0x51])
            .and_then(|size| size.get(..47))
            .expect("the codestream states its size"),
        &[0xFF, 0x52, 0, 12, 0, 0, 0, 1, 1, 32, 4, 4, 0, 1],
        &[0xFF, 0x5C, 0, 100, 0x40],
        &[0x40; 97],
        &[0xFF, 0x90],
        after([0xFF, 0x90]).expect("the codestream has a tile"),
    ]
    .concat();

    let described = Jp2Master::new(bytes).expect("the header parses").describe();
    let factors: Vec<_> = described
        .tiles
        .iter()
        .map(|tiles| tiles.scale_factors.as_slice())
        .collect();
    assert_eq!(factors, [[1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024]]);
    let sizes: Vec<_> = described
        .sizes
        .iter()
        .map(|size| (size.width, size.height))
        .collect();
    assert_eq!(
        sizes,
        [
            (1, 1),
            (2, 2),
            (4, 3),
            (8, 6),
            (16, 12),
            (32, 24),
            (64, 48),
            (128, 96),
            (256, 192),
            (512, 384),
            (1024, 768)
        ]
    );
}

#[test]
fn a_ladder_ends_with_the_codestream_the_image_or_the_last_factor() {
    for ((width, height), resolution_levels, reduced) in [
        // None declared, one, and one more.
        ((1024, 768), 0, 0),
        ((1024, 768), 1, 0),
        ((1024, 768), 2, 1),
        // One pixel by one is the last level, and may be the only one.
        ((1, 1), 33, 0),
        ((2, 1), 33, 1),
        ((1, 2), 33, 1),
        ((1024, 1), 33, 10),
        ((1025, 1), 33, 11),
        // The last factor a level can have is 2^31.
        ((u32::MAX, 1), 32, 31),
        ((u32::MAX, 1), 33, 31),
    ] {
        assert_eq!(
            ladder_of((0, 0), (width, height), resolution_levels)
                .reduced
                .len(),
            reduced,
            "{width}\u{d7}{height}, {resolution_levels} levels"
        );
    }
}

/// A side of the grid from `start` to `end`, sampled at every `sampling`th
/// point.
fn side(start: u32, end: u32, sampling: u8) -> Side {
    Side {
        start,
        end,
        sampling: points_of(sampling),
    }
}

/// The size of each level of an image whose columns and rows are these
/// sides, in a codestream of the most levels there can be, the largest
/// first.
fn sizes(columns: Side, rows: Side) -> Vec<(u32, u32)> {
    let ((left, width), (top, height)) = (columns.samples(), rows.samples());
    let ladder = ladder_of((left, top), (width, height), 33);
    iter::once(&ladder.base)
        .chain(&ladder.reduced)
        .map(|level| (level.width, level.height))
        .collect()
}

#[test]
fn a_levels_size_is_the_grids() {
    let widths = |start, end| -> Vec<u32> {
        sizes(side(start, end, 1), side(0, 256, 1))
            .into_iter()
            .map(|(width, _)| width)
            .collect()
    };
    assert_eq!(widths(0, 256), [256, 128, 64, 32, 16, 8, 4, 2, 1]);
    assert_eq!(widths(1, 256), [255, 127, 63, 31, 15, 7, 3, 1]);
    assert_eq!(widths(5, 261), [256, 128, 64, 32, 16, 8, 4, 2, 1]);
}

#[test]
fn a_ladder_ends_before_a_level_with_no_pixel() {
    // Columns 5 and 6: halved, the grid has column 3 there, and halved
    // again none.
    assert_eq!(sizes(side(5, 7, 1), side(0, 8, 1)), [(2, 8), (1, 4)]);
    assert_eq!(sizes(side(0, 8, 1), side(5, 7, 1)), [(8, 2), (4, 1)]);
}

#[test]
fn an_images_pixels_are_the_areas_at_its_sampling() {
    for (side, samples) in [
        (side(0, 255, 1), (0, 255)),
        (side(0, 255, 2), (0, 128)),
        (side(1, 255, 2), (1, 127)),
        (side(2, 256, 2), (1, 127)),
        (side(1, 257, 2), (1, 128)),
    ] {
        assert_eq!(side.samples(), samples, "{side:?}");
    }
}

#[test]
fn a_levels_pixels_are_asked_for_by_their_grid_points() {
    let factor = |value| NonZeroU32::new(value).expect("the factor is not zero");
    for (side, reduction, pixels, points) in [
        // At the origin, the points are the pixels times the factor.
        (side(0, 256, 1), 1, (3, 5), (3, 5)),
        (side(0, 256, 1), 4, (3, 5), (12, 20)),
        // The last pixel of a level ends with the area.
        (side(0, 255, 1), 2, (127, 1), (254, 1)),
        // Points 1 to 255: the half level's first pixel is at 2, and the
        // points are counted from 1.
        (side(1, 256, 1), 1, (0, 1), (0, 1)),
        (side(1, 256, 1), 1, (254, 1), (254, 1)),
        (side(1, 256, 1), 2, (0, 1), (1, 2)),
        (side(1, 256, 1), 2, (126, 1), (253, 2)),
        (side(1, 256, 1), 2, (0, 127), (1, 254)),
        // A pixel to every second point, and at half size every fourth.
        (side(0, 255, 2), 1, (0, 128), (0, 255)),
        (side(0, 255, 2), 1, (5, 1), (10, 2)),
        (side(0, 255, 2), 2, (5, 1), (20, 4)),
        (side(3, 255, 2), 2, (0, 1), (1, 4)),
    ] {
        assert_eq!(
            side.points(factor(reduction), pixels),
            points,
            "{side:?} by {reduction}, {pixels:?}"
        );
    }
}

#[test]
fn a_component_starts_late_where_a_pixel_comes_before_its_first_sample() {
    // The levels, by how many times they halve the image, at which a
    // component sampled at every second point starts late: as `j2k` decodes
    // 4:2:0 masters with their corners there.
    for (start, late) in [
        (0, vec![]),
        (1, vec![0, 1, 2]),
        (2, vec![1, 2]),
        (3, vec![0, 2]),
        (4, vec![2]),
        (6, vec![1]),
        (8, vec![]),
    ] {
        let side = side(start, 5000, 1);
        let found: Vec<u32> = (0..3)
            .filter(|level| {
                NonZeroU32::new(2_u32.pow(*level))
                    .is_some_and(|factor| side.starts_before(2, factor))
            })
            .collect();
        assert_eq!(found, late, "from {start}");
        assert!(!side.starts_before(1, NonZeroU32::MIN), "its own sampling");
    }
    // Every component subsampled alike has a sample at each pixel.
    assert!(!side(1, 5000, 2).starts_before(2, NonZeroU32::MIN));
}

#[test]
fn a_gray_master_decodes_to_gray() {
    let gray = Raster::new(2, 1, Layout::Gray8, vec![9, 200]).expect("the raster is whole");
    let bytes = encode(&Picture::Opaque(gray.clone()), Format::Jp2).expect("the raster encodes");
    let mut master = Jp2Master::new(bytes).expect("the master opens");
    let whole = CropRect {
        x: 0,
        y: 0,
        width: 2,
        height: 1,
    };
    assert_eq!(
        master.decode_crop(whole, (2, 1)).expect("the crop decodes"),
        gray
    );
}

/// A palette master: 128×96, one component at three resolution levels, and
/// a palette of three columns.
const PALETTE: &[u8] = include_bytes!("../../../../../tests/fixtures/jp2_palette.jp2");

/// The output that `bytes` open to as a JP2.
///
/// # Errors
///
/// The words they are refused with.
fn opened(bytes: Vec<u8>) -> Result<(PixelFormat, Layout), String> {
    Jp2Master::new(bytes)
        .map(|master| master.output)
        .map_err(|err| err.to_string())
}

/// The words a JP2 is refused with for `what` it is.
fn refusal_of(what: &str) -> String {
    outside_the_matrix(what, INPUT).to_string()
}

/// `file` with the bytes after its first `mark` replaced by `with`.
fn patched(file: &[u8], mark: &[u8], with: &[u8]) -> Vec<u8> {
    let start = file
        .windows(mark.len())
        .position(|run| run == mark)
        .expect("the file holds the mark");
    let (before, after) = file.split_at(start.saturating_add(mark.len()));
    [
        before,
        with,
        after.get(with.len()..).expect("bytes to replace"),
    ]
    .concat()
}

/// The committed master, its components rewritten to be sampled at every
/// `across`th column and `down`th row (ITU-T T.800, A.5.1).
fn sampled(across: u8, down: u8) -> Vec<u8> {
    let component = [7, across, down];
    patched(PYRAMID, &[0, 0, 0, 0, 0, 3], &component.repeat(3))
}

#[test]
fn a_tile_is_published_in_samples() {
    for (bytes, size, tile) in [
        (sampled(1, 1), (1024, 768), (512, None)),
        (sampled(2, 2), (512, 384), (256, None)),
        (sampled(2, 1), (512, 768), (256, Some(512))),
        // Rounded up.
        (sampled(3, 3), (342, 256), (171, None)),
    ] {
        let described = Jp2Master::new(bytes).expect("the header parses").describe();
        assert_eq!((described.width, described.height), size);
        let tiles: Vec<_> = described
            .tiles
            .iter()
            .map(|tiles| (tiles.width, tiles.height))
            .collect();
        assert_eq!(tiles, [tile], "{size:?}");
    }
}

#[test]
fn a_two_component_master_is_unsupported() {
    let samples = j2k::J2kLosslessSamples {
        data: &[9, 200],
        width: 1,
        height: 1,
        components: 2,
        bit_depth: 8,
        signed: false,
    };
    let encoded = j2k::encode_j2k_lossless(samples, &j2k::J2kLosslessEncodeOptions::default())
        .expect("the samples encode");
    assert_eq!(
        opened(encoded.codestream),
        Err(refusal_of("a JP2 of 2 channels, not gray or RGB"))
    );
}

#[test]
fn the_output_is_chosen_from_the_channels_the_palette_makes() {
    assert_eq!(
        opened(PALETTE.to_vec()),
        Ok((PixelFormat::Rgb8, Layout::Rgb8))
    );
    let mut master = Jp2Master::new(PALETTE.to_vec()).expect("the master opens");
    assert_eq!(master.ladder, ladder_of((0, 0), (128, 96), 1));
    // Index 200, by the palette's own rule: 73i, 255 - i and 151i.
    let corner = CropRect {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
    };
    let pixel = master
        .decode_crop(corner, (1, 1))
        .expect("the pixel decodes");
    assert_eq!(pixel.data(), [8, 55, 248]);
}

#[test]
fn a_colour_its_channels_cannot_be_is_refused_when_opened() {
    // The colour box of three components, rewritten to say greyscale
    // (ISO/IEC 15444-1, Table I.10).
    let colr = b"colr\x01\0\0";
    assert_eq!(
        opened(patched(PYRAMID, colr, &17_u32.to_be_bytes())),
        Err(refusal_of(
            "a JP2 that is not read: unsupported: backend color space cannot be mapped to \
            requested pixel format"
        ))
    );
}

#[test]
fn a_file_that_is_no_jp2_is_corrupt() {
    let cut = PYRAMID.get(..15000).expect("the fixture is longer");
    assert_eq!(
        opened(cut.to_vec()),
        Err(
            "corrupt master: JP2 parse: input truncated at offset 85 while reading box payload"
                .to_owned()
        )
    );
}

#[test]
fn debug_shows_everything_but_the_bytes() {
    let mut master = pyramid().expect("the master opens");
    for (allow, parallelism) in [(true, "Auto"), (false, "Serial")] {
        master.set_internal_parallelism(allow);
        assert_eq!(
            format!("{master:?}"),
            format!(
                "Jp2Master {{ ladder: {:?}, output: (Rgb8, Rgb8), full_size_only: None, \
                is_classic_lossless: true, is_kept_by_htj2k: true, \
                sides: ({:?}, {:?}), tile: (512, 512), \
                parallelism: {parallelism}, .. }}",
                ladder_of((0, 0), (1024, 768), 4),
                side(0, 1024, 1),
                side(0, 768, 1)
            )
        );
    }
}

#[test]
fn only_a_large_master_without_a_pyramid_is_advised_to_grow_one() {
    let remedy = "convert with: opj_decompress -i in.jp2 -o plain.ppm && ojph_compress -i \
        plain.ppm -o out.j2c -reversible true -num_decomps 5 -tile_size \"{1024,1024}\"";
    let one_level =
        "large JP2 with a single resolution level: zoomed-out requests decode the full image";
    let classic = "large lossless JP2 in the classic coding: an HTJ2K copy holds the same pixels \
        and decodes faster, in a larger file";
    for (width, resolution_levels, what) in [
        (2001, 1, Some(one_level)),
        // Four million pixels exactly are not large.
        (2000, 1, None),
        (2001, 2, Some(classic)),
        (2000, 2, None),
    ] {
        let mut master = pyramid().expect("the master opens");
        master.ladder = ladder_of((0, 0), (width, 2000), resolution_levels);
        let advised: Vec<_> = master.advisories().iter().map(Advice::to_string).collect();
        let expected: Vec<_> = what
            .iter()
            .map(|said| format!("{said} \u{2014} {remedy}"))
            .collect();
        assert_eq!(
            advised, expected,
            "{width}\u{d7}2000, {resolution_levels} levels"
        );
    }
}

/// Samples of an image of this `size`, so many `channels` to a pixel and
/// `bits` to a sample, in as many whole bytes as those take. No two rows or
/// columns next to each other are alike, and from 8 bits on the channels
/// differ.
fn samples((width, height): (u32, u32), channels: u32, bits: u8) -> Vec<u8> {
    let kept = usize::from(bits.div_ceil(8));
    let largest = 2_u32.pow(bits.into()).saturating_sub(1);
    (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| (1..=channels).map(move |channel| (x ^ y).wrapping_mul(channel)))
        .flat_map(|value| (value & largest).to_le_bytes().into_iter().take(kept))
        .collect()
}

/// `codestream` as a JP2 file, its colour gray or sRGB.
fn wrapped(codestream: &[u8]) -> Vec<u8> {
    j2k::wrap_j2k_codestream(codestream, j2k::J2kFileWrapOptions::jp2())
        .expect("the codestream is wrapped")
}

/// The lossless codestream of the [`samples`] of an image.
fn lossless(
    size: (u32, u32),
    channels: u16,
    bits: u8,
    options: &j2k::J2kLosslessEncodeOptions,
) -> Vec<u8> {
    let described = j2k::J2kLosslessSamples {
        data: &samples(size, channels.into(), bits),
        width: size.0,
        height: size.1,
        components: channels,
        bit_depth: bits,
        signed: false,
    };
    j2k::encode_j2k_lossless(described, options)
        .expect("the samples encode")
        .codestream
}

/// The masters of one colour and depth that are named for the HTJ2K command,
/// and what each is.
fn named(channels: u8, bits: u8) -> [(&'static str, Vec<u8>); 5] {
    let options = j2k::J2kLosslessEncodeOptions::default();
    let apart = options.with_reversible_transform(j2k::ReversibleTransform::None53);
    let whole = lossless((256, 192), channels.into(), bits, &options);
    // Every power of two the coding divides the grid by divides this.
    let far = 0x0001_0000;
    let area = [far + 256, far + 192, far, far, 256, 192, far, far];
    // The same samples, each at every second point of a grid twice as large.
    let spread = laid(&whole, channels, &[512, 384, 0, 0, 512, 384, 0, 0]);
    let component = [bits.saturating_sub(1), 2, 2];
    let halved = patched(
        &spread,
        &[0, 0, 0, 0, 0, channels],
        &component.repeat(channels.into()),
    );
    [
        ("whole", wrapped(&whole)),
        ("off the origin", wrapped(&laid(&whole, channels, &area))),
        ("half-sampled", wrapped(&halved)),
        (
            "of no colour transform",
            wrapped(&lossless((256, 192), channels.into(), bits, &apart)),
        ),
        ("a codestream alone", whole),
    ]
}

#[test]
fn an_htj2k_copy_holds_its_masters_pixels() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/jp2_lossless4k.jp2"
    );
    let lossless4k = fs::read(fixture).expect("the master is readable");
    let corner = include_bytes!("../../../../../tests/fixtures/jp2_corner_5_7.jp2");
    let mut rows = vec![
        ("4096 px".to_owned(), lossless4k),
        ("at 5,7".to_owned(), corner.to_vec()),
    ];
    for channels in [1, 3] {
        for bits in [1, 4, 8, 10, 12, 16] {
            let masters = named(channels, bits).map(|(what, bytes)| {
                let row = format!("{channels} channels of {bits} bits, {what}");
                (row, bytes)
            });
            rows.extend(masters);
        }
    }
    for (what, bytes) in rows {
        let mut master = Jp2Master::new(bytes.clone()).expect("the master opens");
        let pixels = whole(&mut master);
        if !master.ladder.is_large() {
            master.ladder = ladder_of((0, 0), (2001, 2000), 2);
        }
        let advice = advice_of(&master);
        assert!(advice.what.contains("classic coding"), "{what}");
        let mut copy = remedied(&bytes, &advice.remedy);
        assert!(whole(copy.as_mut()) == pixels, "{what}");
    }
}

#[test]
fn a_one_level_jp2_is_told_the_htj2k_command() {
    let size = (2001, 2000);
    let options = j2k::J2kLosslessEncodeOptions::default().with_max_decomposition_levels(Some(0));
    let through = options.with_block_coding_mode(j2k::J2kBlockCodingMode::HighThroughput);
    let lossy = j2k::encode_j2k_lossy(
        j2k::J2kLossySamples {
            data: &samples(size, 3, 8),
            width: size.0,
            height: size.1,
            components: 3,
            bit_depth: 8,
            signed: false,
        },
        &j2k::J2kLossyEncodeOptions::default().with_max_decomposition_levels(Some(0)),
    )
    .expect("the samples encode");
    let masters = [
        ("lossy", lossy.codestream),
        ("lossless", lossless(size, 3, 8, &options)),
        ("HTJ2K", lossless(size, 3, 8, &through)),
    ];
    thread::scope(|scope| {
        for (what, bytes) in masters {
            scope.spawn(move || {
                let mut master = Jp2Master::new(bytes.clone()).expect("the master opens");
                let advice = advice_of(&master);
                assert_eq!(
                    advice.what,
                    "large JP2 with a single resolution level: zoomed-out requests decode the \
                    full image",
                    "{what}"
                );
                assert_eq!(advice.remedy, to_htj2k(Layout::Rgb8), "{what}");
                let mut copy = remedied(&bytes, &advice.remedy);
                let factors: Vec<_> = copy
                    .describe()
                    .tiles
                    .iter()
                    .map(|tiles| tiles.scale_factors.clone())
                    .collect();
                assert_eq!(factors, [[1, 2, 4, 8, 16, 32]], "{what}");
                assert!(whole(copy.as_mut()) == whole(&mut master), "{what}");
            });
        }
    });
}

#[test]
fn a_kind_with_no_proven_htj2k_copy_is_not_advised_one() {
    let [_, _, subsampled] = CORNERS;
    let plain = |bits| lossless((64, 48), 3, bits, &j2k::J2kLosslessEncodeOptions::default());
    // The highest bit of a component's depth says that it is signed (ITU-T
    // T.800, Table A.11).
    let signed = patched(&plain(8), &[0, 0, 0, 0, 0, 3], &[0x87, 1, 1].repeat(3));
    let channels = [1, 2, 3].map(|index| j2k::J2kChannelDefinition {
        channel_index: index - 1,
        channel_type: j2k::J2kChannelType::Color,
        association: j2k::J2kChannelAssociation::Color { index },
    });
    let boxes = j2k::J2kFileBoxMetadata {
        channel_definitions: &channels,
        ..j2k::J2kFileBoxMetadata::empty()
    };
    let options = j2k::J2kFileWrapOptions::jp2().with_metadata(boxes);
    let defined = j2k::wrap_j2k_codestream(&plain(8), options).expect("the codestream is wrapped");
    // 18 is sYCC (ISO/IEC 15444-1, Table I.10).
    let luma_and_chroma = patched(PYRAMID, b"colr\x01\0\0", &18_u32.to_be_bytes());
    for (what, bytes) in [
        ("sYCC", luma_and_chroma),
        ("subsampled chroma", subsampled.to_vec()),
        ("sampled by 2 across alone", sampled(2, 1)),
        ("signed", signed),
        ("of 9 bits", plain(9)),
        ("with its channels defined", defined),
    ] {
        let mut master = Jp2Master::new(bytes).expect("the master opens");
        assert!(master.is_classic_lossless, "{what}");
        master.ladder = ladder_of((0, 0), (2001, 2000), 2);
        assert_eq!(master.advisories(), [], "{what}");
        master.ladder = ladder_of((0, 0), (2001, 2000), 1);
        assert_eq!(
            advice_of(&master).to_string(),
            "large JP2 with a single resolution level: zoomed-out requests decode the full image \
            \u{2014} encode it again from its source with resolution levels",
            "{what}"
        );
    }
}

#[test]
fn a_lossy_or_htj2k_master_with_levels_is_not_advised() {
    let options = j2k::J2kLosslessEncodeOptions::default()
        .with_block_coding_mode(j2k::J2kBlockCodingMode::HighThroughput);
    let lossy = include_bytes!("../../../../../tests/fixtures/jp2_lossy.jp2");
    for bytes in [lossy.to_vec(), lossless((64, 48), 3, 8, &options)] {
        let mut master = Jp2Master::new(bytes).expect("the master opens");
        assert!(master.is_kept_by_htj2k);
        master.ladder = ladder_of((0, 0), (2001, 2000), 2);
        assert_eq!(master.advisories(), []);
    }
}

#[test]
fn a_large_master_served_from_its_full_size_alone_is_told_why() {
    let [_, at_2_2, _] = CORNERS;
    // The lossy one is a level off where OpenJPEG rounds another way.
    for (bytes, what, remedy, difference) in [
        (
            PALETTE,
            "large JP2 with a palette: zoomed-out requests decode the full image",
            "convert with: vips tiffsave \"in.jp2[fail_on=warning]\" out.tif --tile --pyramid --compression deflate",
            0,
        ),
        (
            at_2_2,
            "large JP2 whose reduced levels are not read right: zoomed-out requests decode the \
            full image",
            "convert with: opj_decompress -i in.jp2 -o plain.ppm && vips tiffsave plain.ppm \
            out.tif --tile --pyramid --compression deflate",
            1,
        ),
    ] {
        let mut master = Jp2Master::new(bytes.to_vec()).expect("the master opens");
        let small = master.ladder.clone();
        let pixels = whole(&mut master);
        master.ladder = ladder_of((0, 0), (2000, 2000), 1);
        assert_eq!(master.advisories(), [], "{what}");
        master.ladder = ladder_of((0, 0), (2001, 2000), 1);
        let advice = advice_of(&master);
        assert_eq!(advice.what, what);
        assert_eq!(advice.remedy.to_string(), remedy);

        let mut copy = remedied(bytes, &advice.remedy);
        assert_eq!(copy.dimensions(), (small.base.width, small.base.height));
        let largest = whole(copy.as_mut())
            .data()
            .iter()
            .zip(pixels.data())
            .map(|(copied, own)| copied.abs_diff(*own))
            .max();
        assert_eq!(largest, Some(difference), "{what}");
    }
}

/// The 4:2:0 masters whose corners are at 1,1, at 2,2 and at 8,8 of the grid,
/// each 256 × 192 at three resolution levels.
const CORNERS: [&[u8]; 3] = [
    include_bytes!("../../../../../tests/fixtures/jp2_subsampled_corner_1_1.jp2"),
    include_bytes!("../../../../../tests/fixtures/jp2_subsampled_corner_2_2.jp2"),
    include_bytes!("../../../../../tests/fixtures/jp2_subsampled_corner_8_8.jp2"),
];

#[test]
fn a_ladder_ends_before_the_first_level_read_wrong() {
    let [_, at_2_2, at_8_8] = CORNERS;
    for (bytes, origin, levels, why) in [
        (at_2_2, (2, 2), 1, Some(FullSizeOnly::LateSamples)),
        (at_8_8, (8, 8), 3, None),
        // Wrong at half size and right again at a quarter, across and down.
        (
            &moved(at_8_8, 6, 0),
            (6, 0),
            1,
            Some(FullSizeOnly::LateSamples),
        ),
        (
            &moved(at_8_8, 0, 6),
            (0, 6),
            1,
            Some(FullSizeOnly::LateSamples),
        ),
        // Wrong at a quarter alone.
        (&moved(at_8_8, 4, 0), (4, 0), 2, None),
    ] {
        let master = Jp2Master::new(bytes.to_vec()).expect("full size is read right");
        assert_eq!(master.ladder, ladder_of(origin, (256, 192), levels));
        assert_eq!(master.full_size_only, why, "from {origin:?}");
    }
}

/// A 256 × 192 master whose corner is at 8,8, its header rewritten to put it
/// at `left`, `top` (ITU-T T.800, A.5.1).
fn moved(master: &[u8], left: u32, top: u32) -> Vec<u8> {
    let area = [left.saturating_add(256), top.saturating_add(192), left, top];
    laid(master, 3, &area)
}

/// `master`, of so many `channels`, with its place on the grid rewritten from
/// the area's far corner on: that, its near one, a tile's size and the first
/// tile's corner, each across and then down (ITU-T T.800, A.5.1).
fn laid(master: &[u8], channels: u8, numbers: &[u32]) -> Vec<u8> {
    let length = channels.saturating_mul(3).saturating_add(38);
    let grid: Vec<u8> = numbers.iter().copied().flat_map(u32::to_be_bytes).collect();
    patched(master, &[0xFF, 0x51, 0, length, 0, 0], &grid)
}

#[test]
fn a_component_that_starts_late_at_full_size_is_refused() {
    let [at_1_1, _, at_8_8] = CORNERS;
    let refused = "unsupported master: a JP2 whose first row or column comes before a \
        subsampled component's first sample (opj_decompress is not exact along that row and \
        column either) \u{2014} convert with: opj_decompress -i in.jp2 -o plain.ppm && vips \
        tiffsave plain.ppm out.tif --tile --pyramid --compression deflate";
    for bytes in [at_1_1, &moved(at_8_8, 1, 0), &moved(at_8_8, 0, 1)] {
        let err = Jp2Master::new(bytes.to_vec()).expect_err("the master is refused");
        assert_eq!(err.to_string(), refused);
        let size = remedied(bytes, &remedy_of(err)).dimensions();
        assert_eq!(size, (256, 192));
    }
}

#[test]
fn a_header_that_hides_the_samplings_is_refused_off_the_origin() {
    // One more than the coding style's length (COD, ITU-T T.800, A.6.1):
    // the decoder reads the segment by its content, and the inspection that
    // states the samplings goes by its length.
    let longer = |bytes: &[u8]| patched(bytes, &[0xFF, 0x52, 0], &[13]);
    let [_, _, at_8_8] = CORNERS;
    let refused = "corrupt master: JP2 parse: a header segment is not as long as it says, so \
        where the components of an image off its grid's origin lie is not known";
    for (left, top) in [(8, 8), (8, 0), (0, 8)] {
        assert_eq!(
            opened(longer(&moved(at_8_8, left, top))),
            Err(refused.to_owned()),
            "from {left},{top}"
        );
    }
    let rgb = (PixelFormat::Rgb8, Layout::Rgb8);
    assert_eq!(opened(longer(&moved(at_8_8, 0, 0))), Ok(rgb));
}
