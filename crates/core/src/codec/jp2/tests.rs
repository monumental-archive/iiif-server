// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What a JP2 master decides from its header: the decoder's output, the
//! resolution level a request is decoded at, and its advice.

use std::fs;

use j2k::ReversibleTransform::{None53, Rct53};
use moxcms::ColorProfile;
use rstest::rstest;

use super::*;
use crate::{
    codec::tests::{
        Held, Remedied, advice_of, assert_near, converted_by_vips, held_copy, nonzero, remedied,
        run_on, whole,
    },
    colour::{description, tests::encoded},
    encode::{JpegQuality, encode},
    grammar::Format,
    image::Picture,
};

/// The committed JP2 master: 1024×768 RGB in 512 px tiles, at four
/// resolution levels.
const PYRAMID: &[u8] = include_bytes!("../../../../../tests/fixtures/rgb_pyramid.jp2");

/// The ladder of an image of this `size`, its first pixel at `origin`, whose
/// codestream has so many `resolution_levels`, each read right.
fn ladder_of(origin: (u32, u32), size: (u32, u32), resolution_levels: u8) -> Ladder {
    Ladder::on_grid(
        origin,
        (nonzero(size.0), nonzero(size.1)),
        halvings(resolution_levels),
    )
}

/// # Errors
///
/// The fixture does not open.
fn pyramid() -> Result<Jp2Master, CodecError> {
    Jp2Master::new(PYRAMID.to_vec(), &Engine::default())
}

#[test]
fn a_crop_is_decoded_at_the_deepest_level_with_enough_detail() {
    let mut master = pyramid().expect("the master opens");
    let crop = CropRect {
        x: 512,
        y: 256,
        width: nonzero(256),
        height: nonzero(128),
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
        let wanted = (nonzero(output.0), nonzero(output.1));
        let raster = master.decode_crop(crop, wanted).expect("the crop decodes");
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

    let described = Jp2Master::new(bytes, &Engine::default())
        .expect("the header parses")
        .describe();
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
    ladder
        .levels()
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
    let bytes = encode(
        &Picture::Opaque(gray.clone()),
        Format::Jp2,
        JpegQuality::DEFAULT,
    )
    .expect("the raster encodes");
    let mut master = Jp2Master::new(bytes, &Engine::default()).expect("the master opens");
    let whole = CropRect {
        x: 0,
        y: 0,
        width: nonzero(2),
        height: nonzero(1),
    };
    assert_eq!(
        master
            .decode_crop(whole, (nonzero(2), nonzero(1)))
            .expect("the crop decodes"),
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
    Jp2Master::new(bytes, &Engine::default())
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
        let described = Jp2Master::new(bytes, &Engine::default())
            .expect("the header parses")
            .describe();
        assert_eq!((described.width.get(), described.height.get()), size);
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
    let mut master =
        Jp2Master::new(PALETTE.to_vec(), &Engine::default()).expect("the master opens");
    assert_eq!(master.ladder, ladder_of((0, 0), (128, 96), 1));
    // Index 200, by the palette's own rule: 73i, 255 - i and 151i.
    let corner = CropRect {
        x: 0,
        y: 0,
        width: nonzero(1),
        height: nonzero(1),
    };
    let pixel = master
        .decode_crop(corner, (nonzero(1), nonzero(1)))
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
                "Jp2Master {{ kind: Jp2, ladder: {:?}, output: (Rgb8, Rgb8), \
                colour: {:?}, full_size_only: None, is_classic_lossless: true, is_kept_by_htj2k: true, \
                sides: ({:?}, {:?}), tile: (512, 512), \
                parallelism: {parallelism}, .. }}",
                ladder_of((0, 0), (1024, 768), 4),
                Engine::default().conversion(None, Model::Rgb, Depth::Eight),
                side(0, 1024, 1),
                side(0, 768, 1)
            )
        );
    }
}

#[test]
fn only_a_large_master_without_a_pyramid_is_advised_to_grow_one() {
    let remedy = if cfg!(windows) {
        "convert with: opj_decompress -i in.jp2 -o plain.ppm, then: ojph_compress -i plain.ppm \
        -o out.j2c -reversible true -num_decomps 5 -tile_size \"{1024,1024}\""
    } else {
        "convert with: opj_decompress -i in.jp2 -o plain.ppm && ojph_compress -i plain.ppm \
        -o out.j2c -reversible true -num_decomps 5 -tile_size \"{1024,1024}\""
    };
    for (width, resolution_levels, what) in [
        (2001, 1, Some(ONE_LEVEL)),
        // Four million pixels exactly are not large.
        (2000, 1, None),
        (2001, 2, Some(CLASSIC)),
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
/// `bits` to a sample, in as many whole bytes as those take. They are a ramp
/// over nearly the whole range of a sample, the other way in every second
/// channel, under noise a sixteenth of that range high: the encoder refuses
/// levels of noise alone.
fn samples((width, height): (u32, u32), channels: u32, bits: u8) -> Vec<u8> {
    let kept = usize::from(bits.div_ceil(8));
    let unused = u32::BITS.saturating_sub(bits.into());
    let step = |side: u32| 0x7000_0000_u32.checked_div(side).unwrap_or(0);
    let (across, down) = (step(width), step(height));
    (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|at| (0..channels).map(move |channel| (at, channel)))
        .zip(0_u32..)
        .map(|(((x, y), channel), index)| {
            // The golden ratio of 2^32, by which Fibonacci hashing multiplies.
            let noise = index.wrapping_mul(0x9E37_79B9) >> 4_i32;
            let ramp = x.wrapping_mul(across).wrapping_add(y.wrapping_mul(down));
            let value = ramp.wrapping_add(noise);
            if channel % 2 == 0 { value } else { !value }
        })
        .flat_map(|value| (value >> unused).to_le_bytes().into_iter().take(kept))
        .collect()
}

/// The [`samples`] of an image as a PNM file holds them: the higher byte of
/// each first.
fn pnm_samples(size: (u32, u32), (channels, bits): (u8, u8)) -> Vec<u8> {
    let mut data = samples(size, channels.into(), bits);
    if bits > 8 {
        for pair in data.as_chunks_mut::<2>().0 {
            pair.reverse();
        }
    }
    data
}

/// The lossless codestream of the [`samples`] of an image.
fn lossless(
    size: (u32, u32),
    (channels, bits): (u8, u8),
    options: &j2k::J2kLosslessEncodeOptions,
) -> Vec<u8> {
    let described = j2k::J2kLosslessSamples {
        data: &samples(size, channels.into(), bits),
        width: size.0,
        height: size.1,
        components: channels.into(),
        bit_depth: bits,
        signed: false,
    };
    j2k::encode_j2k_lossless(described, options)
        .expect("the samples encode")
        .codestream
}

/// The lossy codestream of the [`samples`] of an 8-bit RGB image.
fn lossy(size: (u32, u32), options: &j2k::J2kLossyEncodeOptions) -> Vec<u8> {
    let described = j2k::J2kLossySamples {
        data: &samples(size, 3, 8),
        width: size.0,
        height: size.1,
        components: 3,
        bit_depth: 8,
        signed: false,
    };
    j2k::encode_j2k_lossy(described, options)
        .expect("the samples encode")
        .codestream
}

/// `codestream` as a file, its colour gray or sRGB.
fn wrapped(codestream: &[u8], blocks: j2k::J2kBlockCodingMode) -> Vec<u8> {
    let options = match blocks {
        j2k::J2kBlockCodingMode::Classic => j2k::J2kFileWrapOptions::jp2(),
        j2k::J2kBlockCodingMode::HighThroughput => j2k::J2kFileWrapOptions::jph(),
    };
    j2k::wrap_j2k_codestream(codestream, options).expect("the codestream is wrapped")
}

/// The size of an image in four tiles.
const TILED: (u32, u32) = (101, 71);

/// The size of its first tile. The others are what is left of the image, so
/// they start at odd places.
const TILE: (u32, u32) = (53, 39);

/// Where a tile of the image of four starts, and its size: the one to the
/// `right` or not, `below` or not.
fn tile_area(right: bool, below: bool) -> ((u32, u32), (u32, u32)) {
    let side = |is_second: bool, tile: u32, image: u32| {
        if is_second {
            (tile, image.saturating_sub(tile))
        } else {
            (0, tile)
        }
    };
    let (left, width) = side(right, TILE.0, TILED.0);
    let (top, height) = side(below, TILE.1, TILED.1);
    ((left, top), (width, height))
}

/// The main header of `codestream` and each of its tile-parts, in order.
fn tile_parts(codestream: &[u8]) -> (&[u8], Vec<&[u8]>) {
    let marker = [0xFF, 0x90, 0, 10];
    let first = codestream
        .windows(marker.len())
        .position(|run| run == marker)
        .expect("the codestream has a tile");
    let (header, mut rest) = codestream.split_at(first);
    let mut parts = Vec::new();
    while rest.starts_with(&marker) {
        // Its length follows its marker, the segment's length and its tile.
        let field = rest.get(6..).and_then(<[u8]>::first_chunk);
        let length = u32::from_be_bytes(*field.expect("a tile-part's length"));
        let (part, next) = rest.split_at(usize::try_from(length).expect("it fits"));
        parts.push(part);
        rest = next;
    }
    (header, parts)
}

/// One tile of `codestream`, an image of four of so many `channels` and
/// `bits`, as a codestream of its own that lies where the tile did, with a
/// sample at every `step`th point of the grid (ITU-T T.800, A.4.2 and A.5.1).
///
/// A tile is coded by its place on the grid, so its bytes are right there and
/// nowhere else.
fn tile_alone(
    codestream: &[u8],
    (channels, bits): (u8, u8),
    (right, below): (bool, bool),
    step: u8,
) -> Vec<u8> {
    let (header, tiles) = tile_parts(codestream);
    let index = usize::from(right).saturating_add(usize::from(below).saturating_mul(2));
    let tile = tiles.get(index).expect("the codestream has the tile");

    let ((left, top), (width, height)) = tile_area(right, below);
    let points = |samples: u32| samples.saturating_mul(step.into());
    // The first sample is the first at or past the image's corner, which need
    // not be on one.
    let corner = |samples: u32| points(samples).saturating_sub(u32::from(step).saturating_sub(1));
    let near = [corner(left), corner(top)];
    let far = [
        points(left.saturating_add(width)),
        points(top.saturating_add(height)),
    ];
    let tile_size = [
        far[0].saturating_sub(near[0]),
        far[1].saturating_sub(near[1]),
    ];
    let grid = [far, near, tile_size, near].concat();
    let mut size: Vec<u8> = grid.into_iter().flat_map(u32::to_be_bytes).collect();
    size.extend([0, channels]);
    size.extend([bits.saturating_sub(1), step, step].repeat(channels.into()));
    // The size comes first of all, after what the decoder must be capable of.
    let start = header.get(..8).expect("the header has a size");
    [
        patched(header, start, &size),
        patched(tile, &[0xFF, 0x90, 0, 10], &[0, 0]),
        vec![0xFF, 0xD9],
    ]
    .concat()
}

/// A kind of master that is named for the HTJ2K command.
struct Named {
    /// How many channels it has, and bits to a sample.
    depth: (u8, u8),
    /// How its colours are transformed.
    transform: j2k::ReversibleTransform,
    /// Its block coding.
    blocks: j2k::J2kBlockCodingMode,
    /// How many times it is halved: its levels but for the full image.
    levels: u8,
    /// Its place on the grid: which tile of the image of four it is, the one to
    /// the right or not, below or not.
    place: (bool, bool),
    /// The points of the grid from one of its samples to the next.
    step: u8,
    /// Whether it is a file, or a codestream alone.
    is_file: bool,
}

impl Named {
    /// The master.
    fn bytes(&self) -> Vec<u8> {
        let options = j2k::J2kLosslessEncodeOptions::default()
            .with_block_coding_mode(self.blocks)
            .with_reversible_transform(self.transform)
            .with_max_decomposition_levels(Some(self.levels))
            .with_tile_size(Some(TILE));
        let codestream = lossless(TILED, self.depth, &options);
        let master = tile_alone(&codestream, self.depth, self.place, self.step);
        if self.is_file {
            wrapped(&master, self.blocks)
        } else {
            master
        }
    }

    /// The samples it is made of, as a PNM file holds them.
    fn pnm(&self) -> Vec<u8> {
        let (corner, size) = tile_area(self.place.0, self.place.1);
        let [left, top, width, height] = [corner.0, corner.1, size.0, size.1]
            .map(|side| usize::try_from(side).expect("it fits"));
        let pixel = pnm_samples((1, 1), self.depth).len();
        let image = pnm_samples(TILED, self.depth);
        let pixels: Vec<_> = image.chunks(pixel).collect();
        let row = pixels.len().checked_div(71).expect("there are 71 rows");
        pixels
            .chunks(row)
            .skip(top)
            .take(height)
            .flat_map(|line| line.iter().skip(left).take(width))
            .copied()
            .flatten()
            .copied()
            .collect()
    }
}

/// `master` said to be large, at as many resolution levels as it has.
fn enlarged(mut master: Jp2Master) -> Jp2Master {
    let levels = master.ladder.reduced.len().saturating_add(1);
    let resolution_levels = levels.try_into().expect("there are at most 33");
    master.ladder = ladder_of((0, 0), (2001, 2000), resolution_levels);
    assert_eq!(master.ladder.reduced.len().saturating_add(1), levels);
    master
}

/// The HTJ2K copy of `master`, which has its `pixels`. `OpenJPEG` decodes the
/// two to the samples the master was made of, the end of the file `pnm`: every
/// bit of them, where this server decodes to 8.
fn copied_to_htj2k(what: &str, master: &[u8], pixels: &Raster, pnm: &[u8]) -> Remedied {
    let (decompressed, again) = match pixels.layout() {
        Layout::Gray8 => ("plain.pgm", "again.pgm"),
        Layout::Rgb8 => ("plain.ppm", "again.ppm"),
    };
    let Commands {
        input,
        in_order: mut steps,
        output,
        windows: _,
    } = to_htj2k(pixels.layout())
        .commands
        .expect("the remedy has commands");
    steps.push(Step::program(
        "opj_decompress",
        &["-i", output, "-o", again],
    ));
    let [copy, decoded, decoded_again] =
        run_on(&[(input, master)], &steps, [output, decompressed, again])
            .map_err(|err| format!("{what}: {err}"))
            .expect("each command succeeds");
    assert!(decoded.ends_with(pnm), "{what}");
    assert!(decoded_again == decoded, "{what}: the copy has others");
    held_copy(what, copy, &Held::Whole(pixels))
}

/// What a large master with one level is told that it is.
const ONE_LEVEL: &str =
    "large JP2 with a single resolution level: zoomed-out requests decode the full image";

/// What a large lossless master in the classic coding is told that it is.
const CLASSIC: &str = "large lossless JP2 in the classic coding: an HTJ2K copy holds the same \
    pixels and decodes faster, in a larger file";

/// Check that the HTJ2K copy of a master holds its pixels.
fn assert_htj2k_copy_holds(named: &Named) {
    let bytes = named.bytes();
    let mut master = Jp2Master::new(bytes.clone(), &Engine::default()).expect("the master opens");
    let pixels = whole(&mut master);
    let (_, layout) = master.output;
    assert_eq!(master.ladder.reduced.len(), usize::from(named.levels));
    let advice = advice_of(&enlarged(master));
    let expected = if named.levels == 0 {
        ONE_LEVEL
    } else {
        CLASSIC
    };
    assert_eq!(advice.what, expected);
    assert_eq!(advice.remedy, to_htj2k(layout));
    copied_to_htj2k("a named master", &bytes, &pixels, &named.pnm());
}

/// One channel has no colours to transform. An HTJ2K master with levels has no
/// use for another.
#[rstest]
fn an_htj2k_copy_holds_gray(
    #[values(1, 4, 8, 10, 12, 16)] bits: u8,
    #[values(
        (j2k::J2kBlockCodingMode::Classic, 2),
        (j2k::J2kBlockCodingMode::Classic, 0),
        (j2k::J2kBlockCodingMode::HighThroughput, 0)
    )]
    (blocks, levels): (j2k::J2kBlockCodingMode, u8),
    #[values((false, false), (true, false), (false, true), (true, true))] place: (bool, bool),
    #[values(1, 2)] step: u8,
    #[values(true, false)] is_file: bool,
) {
    assert_htj2k_copy_holds(&Named {
        depth: (1, bits),
        transform: Rct53,
        blocks,
        levels,
        place,
        step,
        is_file,
    });
}

#[rstest]
fn an_htj2k_copy_holds_colour(
    #[values(1, 4, 8, 10, 12, 16)] bits: u8,
    #[values(Rct53, None53)] transform: j2k::ReversibleTransform,
    #[values(
        (j2k::J2kBlockCodingMode::Classic, 2),
        (j2k::J2kBlockCodingMode::Classic, 0),
        (j2k::J2kBlockCodingMode::HighThroughput, 0)
    )]
    (blocks, levels): (j2k::J2kBlockCodingMode, u8),
    #[values((false, false), (true, false), (false, true), (true, true))] place: (bool, bool),
    #[values(1, 2)] step: u8,
    #[values(true, false)] is_file: bool,
) {
    assert_htj2k_copy_holds(&Named {
        depth: (3, bits),
        transform,
        blocks,
        levels,
        place,
        step,
        is_file,
    });
}

#[test]
fn a_large_master_openjpeg_wrote_is_copied_to_htj2k() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/jp2_lossless4k.jp2"
    );
    let bytes = fs::read(fixture).expect("the master is readable");
    let mut master = Jp2Master::new(bytes.clone(), &Engine::default()).expect("the master opens");
    let advice = advice_of(&master);
    assert_eq!(advice.what, CLASSIC);
    let pixels = whole(&mut master);
    let what = "a master OpenJPEG wrote";
    remedied(what, &bytes, &advice.remedy, &Held::Whole(&pixels));
}

#[rstest]
fn a_one_level_jp2_is_told_the_htj2k_command(
    #[values(
        j2k::J2kBlockCodingMode::Classic,
        j2k::J2kBlockCodingMode::HighThroughput
    )]
    blocks: j2k::J2kBlockCodingMode,
) {
    let (size, depth) = ((2001, 2000), (3, 8));
    let options = j2k::J2kLosslessEncodeOptions::default()
        .with_block_coding_mode(blocks)
        .with_max_decomposition_levels(Some(0));
    let bytes = lossless(size, depth, &options);
    let mut master = Jp2Master::new(bytes.clone(), &Engine::default()).expect("the master opens");
    let advice = advice_of(&master);
    assert_eq!(advice.what, ONE_LEVEL);
    assert_eq!(advice.remedy, to_htj2k(Layout::Rgb8));
    let pixels = whole(&mut master);
    let copy = copied_to_htj2k("a large one", &bytes, &pixels, &pnm_samples(size, depth));
    let factors: Vec<_> = copy
        .master
        .describe()
        .tiles
        .iter()
        .map(|tiles| tiles.scale_factors.clone())
        .collect();
    assert_eq!(factors, [[1, 2, 4, 8, 16, 32]]);
}

/// Lossless masters of 96 × 64 pixels in the classic coding, of each kind that
/// is not named for the HTJ2K command, halved so many times into
/// `levels`, and what each is.
fn unnamed(levels: u8) -> [(&'static str, Vec<u8>); 6] {
    let classic = j2k::J2kBlockCodingMode::Classic;
    let options =
        j2k::J2kLosslessEncodeOptions::default().with_max_decomposition_levels(Some(levels));
    let plain = lossless((96, 64), (3, 8), &options);
    // The three components, each of 8 bits and sampled at every point.
    let components = [0, 0, 0, 0, 0, 3];
    let [full, half] =
        [((96, 64), 1), ((48, 32), 2)].map(|(size, step)| (samples(size, 1, 8), step));
    let planes = [&full, &half, &half].map(|(data, step)| j2k::J2kLosslessComponentPlane {
        data,
        x_rsiz: *step,
        y_rsiz: *step,
    });
    let subsampled = j2k::J2kLosslessComponentSamples::new(&planes, 96, 64, 8, false)
        .and_then(|image| j2k::encode_j2k_lossless_components(image, &options))
        .expect("the planes encode")
        .codestream;
    let channels =
        [(0, 1), (1, 2), (2, 3)].map(|(channel_index, index)| j2k::J2kChannelDefinition {
            channel_index,
            channel_type: j2k::J2kChannelType::Color,
            association: j2k::J2kChannelAssociation::Color { index },
        });
    let boxes = j2k::J2kFileBoxMetadata {
        channel_definitions: &channels,
        ..j2k::J2kFileBoxMetadata::empty()
    };
    let with_boxes = j2k::J2kFileWrapOptions::jp2().with_metadata(boxes);
    [
        (
            "sYCC",
            // 18 is sYCC (ISO/IEC 15444-1, Table I.10).
            patched(
                &wrapped(&plain, classic),
                b"colr\x01\0\0",
                &18_u32.to_be_bytes(),
            ),
        ),
        ("subsampled chroma", wrapped(&subsampled, classic)),
        (
            "sampled by 2 across alone",
            patched(&plain, &components, &[7, 2, 1].repeat(3)),
        ),
        (
            "signed",
            // The highest bit of a component's depth says that it is signed
            // (ITU-T T.800, Table A.11).
            patched(&plain, &components, &[0x87, 1, 1].repeat(3)),
        ),
        ("of 9 bits", lossless((96, 64), (3, 9), &options)),
        (
            "with its channels defined",
            j2k::wrap_j2k_codestream(&plain, with_boxes).expect("the codestream is wrapped"),
        ),
    ]
}

#[test]
fn a_kind_with_no_proven_htj2k_copy_is_not_advised_one() {
    use j2k::J2kBlockCodingMode::{Classic, HighThroughput};
    for levels in [2, 0] {
        let lossy_ones =
            [("lossy", Classic), ("lossy HTJ2K", HighThroughput)].map(|(what, blocks)| {
                let options = j2k::J2kLossyEncodeOptions::default()
                    .with_block_coding_mode(blocks)
                    .with_max_decomposition_levels(Some(levels));
                (what, lossy((96, 64), &options))
            });
        for (what, bytes) in lossy_ones.into_iter().chain(unnamed(levels)) {
            let master =
                enlarged(Jp2Master::new(bytes, &Engine::default()).expect("the master opens"));
            assert_eq!(master.ladder.reduced.len(), usize::from(levels), "{what}");
            let advised: Vec<_> = master.advisories().iter().map(Advice::to_string).collect();
            let words = format!(
                "{ONE_LEVEL} \u{2014} encode it again from its source with resolution levels"
            );
            let expected = if levels > 0 { vec![] } else { vec![words] };
            assert_eq!(advised, expected, "{what}, halved {levels} times");
        }
    }
}

#[test]
fn an_htj2k_master_with_levels_is_not_advised() {
    let options = j2k::J2kLosslessEncodeOptions::default()
        .with_block_coding_mode(j2k::J2kBlockCodingMode::HighThroughput)
        .with_max_decomposition_levels(Some(2));
    let bytes = lossless((96, 64), (3, 8), &options);
    let master = enlarged(Jp2Master::new(bytes, &Engine::default()).expect("the master opens"));
    assert_eq!(master.ladder.reduced.len(), 2, "it has levels");
    assert_eq!(master.advisories(), []);
}

/// The one piece of advice the master of `bytes`, served from its full size
/// alone, carries once it is said to be large, and its pixels.
fn advised_at_full_size(bytes: &[u8]) -> (Advice, Raster) {
    let mut master = Jp2Master::new(bytes.to_vec(), &Engine::default()).expect("the master opens");
    let pixels = whole(&mut master);
    master.ladder = ladder_of((0, 0), (2000, 2000), 1);
    assert_eq!(master.advisories(), [], "it is not large yet");
    master.ladder = ladder_of((0, 0), (2001, 2000), 1);
    (advice_of(&master), pixels)
}

/// Every remedy that has `vips` read the JP2 itself, and one that does not.
#[test]
fn a_command_on_a_jp2_names_the_build_it_needs_on_windows() {
    let (palette, _) = advised_at_full_size(PALETTE);
    for remedy in [palette.remedy, Remedy::made_plain_first(INPUT)] {
        let elsewhere = remedy.told(false);
        assert!(elsewhere.ends_with("--compression deflate"), "{elsewhere}");
        assert_eq!(
            remedy.told(true),
            format!("{elsewhere} \u{2014} this command needs libvips' `all` build")
        );
    }
    let by_openjpeg = to_htj2k(Layout::Rgb8);
    assert_eq!(
        by_openjpeg.told(true),
        by_openjpeg.told(false).replace(" && ", ", then: ")
    );
}

#[test]
fn a_large_master_with_a_palette_is_told_a_command() {
    let (advice, pixels) = advised_at_full_size(PALETTE);
    let what = "large JP2 with a palette: zoomed-out requests decode the full image";
    assert_eq!(advice.what, what);
    remedied(what, PALETTE, &advice.remedy, &Held::Whole(&pixels));
}

#[test]
fn a_large_master_whose_reduced_levels_are_read_wrong_is_told_in_words() {
    let [_, at_2_2, _] = CORNERS;
    let (advice, _) = advised_at_full_size(at_2_2);
    assert_eq!(
        advice.to_string(),
        "large JP2 whose reduced levels are not read right: zoomed-out requests decode the \
        full image \u{2014} encode it again from its source, at the grid's origin or with no \
        component subsampled"
    );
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
        let master =
            Jp2Master::new(bytes.to_vec(), &Engine::default()).expect("full size is read right");
        assert_eq!(master.ladder, ladder_of(origin, (256, 192), levels));
        assert_eq!(master.full_size_only, why, "from {origin:?}");
    }
}

/// A 256 × 192 master whose corner is at 8,8, its header rewritten to put it
/// at `left`, `top` (ITU-T T.800, A.5.1).
fn moved(master: &[u8], left: u32, top: u32) -> Vec<u8> {
    let area = [left.saturating_add(256), top.saturating_add(192), left, top].map(u32::to_be_bytes);
    patched(master, &[0xFF, 0x51, 0, 47, 0, 0], area.as_flattened())
}

#[test]
fn a_component_that_starts_late_at_full_size_is_refused() {
    let [at_1_1, _, at_8_8] = CORNERS;
    let refused = "unsupported master: a JP2 whose first row or column comes before a \
        subsampled component's first sample \u{2014} encode it again from its source, at the \
        grid's origin or with no component subsampled";
    for bytes in [at_1_1, &moved(at_8_8, 1, 0), &moved(at_8_8, 0, 1)] {
        assert_eq!(opened(bytes.to_vec()), Err(refused.to_owned()));
    }
}

#[test]
fn a_header_with_a_wrong_coding_style_length_is_refused() {
    let [_, _, at_8_8] = CORNERS;
    let palette_golden = include_bytes!("../../../../../tests/fixtures/jp2_openjpeg_palette.ppm");
    let at_8_8_golden =
        include_bytes!("../../../../../tests/fixtures/jp2_openjpeg_subsampled_corner_8_8.ppm");
    for (what, sound, golden) in [
        ("a palette", PALETTE, palette_golden.as_slice()),
        ("from 8,8", at_8_8, at_8_8_golden),
    ] {
        // The segment is 12 bytes long (COD, ITU-T T.800, A.6.1).
        let coding_style = [0xFF, 0x52, 0];
        assert!(patched(sound, &coding_style, &[12]) == sound, "{what}");
        for length in [11, 13] {
            assert_eq!(
                opened(patched(sound, &coding_style, &[length])),
                Err(HEADER_ASTRAY.to_owned()),
                "{what}, its length {length}"
            );
        }
        let pixels = served(sound.to_vec());
        let (_, wanted) = golden
            .split_at_checked(golden.len().saturating_sub(pixels.len()))
            .expect("the golden holds as many samples");
        let furthest = pixels.iter().zip(wanted).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(furthest <= Some(1), "{what}: {furthest:?}");
    }
}

/// The words of a codestream whose main header cannot be walked.
const HEADER_ASTRAY: &str = "corrupt master: JP2 plan: the segments of the codestream's main \
    header do not lead to its first tile-part";

/// The words of a codestream whose tile-parts cannot be walked.
const TILE_PART_ASTRAY: &str = "corrupt master: JP2 plan: the length of a tile-part does not lead \
    to the next, or to the codestream's end";

/// The end marker of a codestream.
const EOC: &[u8] = &[0xFF, 0xD9];

/// A codestream of twelve tiles, four across, each in tile-parts of at most
/// `packets` packets, or in one.
fn twelve_tiles(packets: Option<u16>) -> Vec<u8> {
    let options = j2k::J2kLosslessEncodeOptions::default()
        .with_tile_size(Some((128, 128)))
        .with_tile_part_packet_limit(packets);
    lossless((512, 384), (3, 8), &options)
}

/// A tile-part of the tile `index` that holds `rest` after its first segment,
/// its length written as it is.
fn tile_part(index: u8, rest: &[u8]) -> Vec<u8> {
    let length = u32::try_from(rest.len().saturating_add(12)).expect("it is short");
    let start = [0xFF, 0x90, 0, 10, 0, index];
    [start.as_slice(), &length.to_be_bytes(), &[0, 0], rest].concat()
}

/// `part` with its length written as 0: to the end of the codestream.
fn open_ended(part: &[u8]) -> Vec<u8> {
    patched(part, part.get(..6).expect("a tile-part"), &[0; 4])
}

/// The words a codestream of twelve tiles is refused with when it lacks so
/// many.
fn lacking(missing: u32) -> Result<(PixelFormat, Layout), String> {
    Err(format!(
        "corrupt master: JP2 plan: the codestream lacks {missing} of its 12 tiles"
    ))
}

#[test]
fn a_jp2_that_lacks_a_tile_is_refused() {
    let sound = twelve_tiles(None);
    let (header, tiles) = tile_parts(&sound);
    assert_eq!(tiles.len(), 12);
    let without = |lost: &[u8]| {
        (0..)
            .zip(&tiles)
            .filter(|(index, _)| !lost.contains(index))
            .flat_map(|(_, part)| part.to_vec())
            .collect::<Vec<_>>()
    };
    let last = tiles.last().expect("twelve tiles");
    let again = patched(last, &[0xFF, 0x90, 0, 10], &[0, 3]);
    for (what, parts, missing) in [
        ("one taken out", without(&[5]), 1),
        ("six taken out", without(&[0, 2, 4, 6, 8, 11]), 6),
        (
            "one taken out, the last length 0",
            [without(&[5, 11]), open_ended(last)].concat(),
            1,
        ),
        (
            "one there twice, and another not",
            [without(&[11]), again].concat(),
            1,
        ),
    ] {
        let codestream = [header, &parts, EOC].concat();
        let file = wrapped(&codestream, j2k::J2kBlockCodingMode::Classic);
        assert_eq!(opened(codestream), lacking(missing), "{what}");
        assert_eq!(opened(file), lacking(missing), "{what}, in a file");
    }
}

#[test]
fn a_jp2_that_holds_every_tile_opens() {
    let sound = twelve_tiles(None);
    let (header, tiles) = tile_parts(&sound);
    let (last, before) = tiles.split_last().expect("twelve tiles");
    let after_first = tiles.get(1..).expect("twelve tiles").concat();
    let split = twelve_tiles(Some(1));
    let (_, parts) = tile_parts(&split);
    assert!(parts.len() > 12, "{} tile-parts", parts.len());
    let empty = tile_part(0, &[0xFF, 0x93]);
    // A marker that has no segment (ITU-T T.800, Table A.1), and a comment.
    let more = [0xFF, 0x30, 0xFF, 0x64, 0, 4, 0, 1];
    for (what, codestream) in [
        ("tiles in several parts", split.clone()),
        (
            "a tile whose first part is empty",
            [header, &empty, &tiles.concat(), EOC].concat(),
        ),
        (
            "the last length 0",
            [header, &before.concat(), &open_ended(last), EOC].concat(),
        ),
        (
            "more in the main header",
            [header, &more, &tiles.concat(), EOC].concat(),
        ),
        // The decoder makes the tile gray, which is a fault and not the wanted
        // answer (https://github.com/frames-sg/j2k/issues/502). A tile-part
        // with no data may also be sound, as the next two tests show, so
        // nothing here can tell. It becomes a refusal with a release of `j2k`
        // that refuses the file.
        (
            "a tile with its data removed",
            [header, &empty, &after_first, EOC].concat(),
        ),
        ("as it was encoded", sound.clone()),
    ] {
        let file = wrapped(&codestream, j2k::J2kBlockCodingMode::Classic);
        let served = Ok((PixelFormat::Rgb8, Layout::Rgb8));
        assert_eq!(opened(codestream), served, "{what}");
        assert_eq!(opened(file), served, "{what}, in a file");
    }
}

/// The lossless codestream of a gray picture of 64 by 64 samples.
fn gray_square(data: &[u8]) -> Vec<u8> {
    let described = j2k::J2kLosslessSamples {
        data,
        width: 64,
        height: 64,
        components: 1,
        bit_depth: 8,
        signed: false,
    };
    j2k::encode_j2k_lossless(described, &j2k::J2kLosslessEncodeOptions::default())
        .expect("the samples encode")
        .codestream
}

/// The samples `codestream` is served as, whole.
fn served(codestream: Vec<u8>) -> Vec<u8> {
    let mut master = Jp2Master::new(codestream, &Engine::default()).expect("the master opens");
    whole(&mut master).data().to_vec()
}

#[test]
fn a_tile_whose_packet_headers_stand_in_its_own_is_served() {
    // Every packet of a picture of the middle value is empty: a header alone.
    let picture = [128; 64 * 64];
    let sound = gray_square(&picture);
    let (header, parts) = tile_parts(&sound);
    let packets = parts.first().and_then(|part| part.get(14..));
    assert_eq!(packets, Some([0, 0].as_slice()));
    // The two, in a segment of the tile-part's header (PPT, ITU-T T.800,
    // A.7.5): nothing is left to follow it.
    let packed = [0xFF, 0x61, 0, 5, 0, 0, 0, 0xFF, 0x93];
    let codestream = [header, &tile_part(0, &packed), EOC].concat();
    assert!(served(codestream) == picture);
}

#[test]
fn a_tile_that_holds_no_sample_is_served() {
    let picture = samples((64, 64), 1, 8);
    let sound = gray_square(&picture);
    let (header, parts) = tile_parts(&sound);
    // The grid is 128 columns wide, in tiles of 127, and its samples are at
    // every second (ITU-T T.800, A.5.1): none is in the last column, a
    // tile of its own, so that tile has no packet.
    let size = header.get(4..8).expect("the header has a size");
    let grid = [128_u32, 64, 0, 0, 127, 64, 0, 0].map(u32::to_be_bytes);
    let wide = [grid.as_flattened(), &[0, 1, 7, 2, 1]].concat();
    let codestream = [
        &patched(header, size, &wide),
        &parts.concat(),
        &tile_part(1, &[0xFF, 0x93]),
        EOC,
    ]
    .concat();
    assert!(served(codestream) == picture);
}

#[test]
fn a_codestream_is_found_whichever_way_its_box_states_its_length() {
    let sound = twelve_tiles(None);
    let (header, tiles) = tile_parts(&sound);
    let short = [header, &tiles.get(1..).expect("twelve tiles").concat(), EOC].concat();
    let file = wrapped(&short, j2k::J2kBlockCodingMode::Classic);
    let boxes = file
        .strip_suffix(short.as_slice())
        .and_then(|before| before.strip_suffix(b"jp2c"))
        .and_then(|before| before.split_last_chunk::<4>())
        .map(|(before, _)| before)
        .expect("the codestream is the last box");
    let size = u64::try_from(short.len()).expect("it fits");
    let long = size.saturating_add(16).to_be_bytes();
    let brief = u32::try_from(size.saturating_add(8)).expect("it fits");
    let free = [0, 0, 0, 9, b'f', b'r', b'e', b'e', 0];
    let long_free = [
        &[0, 0, 0, 1],
        b"free".as_slice(),
        &17_u64.to_be_bytes(),
        &[0],
    ]
    .concat();
    for (what, parts) in [
        ("to the end", [&[0; 4], b"jp2c".as_slice(), &short].concat()),
        (
            "in eight bytes",
            [&[0, 0, 0, 1], b"jp2c".as_slice(), &long, &short].concat(),
        ),
        (
            "with boxes on both sides",
            [
                long_free.as_slice(),
                &free,
                &brief.to_be_bytes(),
                b"jp2c",
                &short,
                &free,
            ]
            .concat(),
        ),
    ] {
        let found = codestream_of(&parts);
        assert!(found == Some(short.as_slice()), "{what}");
        assert_eq!(opened([boxes, &parts].concat()), lacking(1), "{what}");
    }
    for (what, parts) in [
        ("no box", [].as_slice()),
        ("no codestream", &free),
        (
            "a length past the end",
            &[0, 0, 0, 10, b'f', b'r', b'e', b'e', 0],
        ),
        (
            "a length that is no box's",
            &[0, 0, 0, 7, b'j', b'p', b'2', b'c', 0],
        ),
        (
            "a long length that is no box's",
            &[0, 0, 0, 1, b'j', b'p', b'2', b'c', 0, 0, 0, 0, 0, 0, 0, 15],
        ),
    ] {
        assert_eq!(codestream_of(parts), None, "{what}");
    }
}

/// The decoder refuses such files itself when it opens them, but for one whose
/// header states a wrong length, which it does not read.
#[test]
fn what_cannot_be_followed_is_refused() {
    let tile = tile_part(0, &[0xFF, 0x93, 1]);
    let stating = |length: u32| patched(&tile, &[0xFF, 0x90, 0, 10, 0, 0], &length.to_be_bytes());
    for (what, rest, refused) in [
        (
            "a segment past the end",
            vec![0xFF, 0x52, 0, 90],
            HEADER_ASTRAY,
        ),
        (
            "a segment cut in its length",
            vec![0xFF, 0x52, 0],
            HEADER_ASTRAY,
        ),
        ("no marker", vec![0, 0xFF, 0x90], HEADER_ASTRAY),
        ("no tile-part", vec![], HEADER_ASTRAY),
        ("a tile-part past the end", stating(16), TILE_PART_ASTRAY),
        (
            "a tile-part one byte short of the end marker",
            [&stating(14), EOC].concat(),
            TILE_PART_ASTRAY,
        ),
        (
            "a tile-part one byte short of the next",
            [&stating(14), tile.as_slice(), EOC].concat(),
            TILE_PART_ASTRAY,
        ),
        ("no end marker", tile.clone(), TILE_PART_ASTRAY),
        (
            "a tile-part cut in its length",
            vec![0xFF, 0x90, 0, 10, 0, 0, 0],
            TILE_PART_ASTRAY,
        ),
    ] {
        let codestream = [[0xFF, 0x4F].as_slice(), &rest].concat();
        let words = missing_tiles(&codestream, 1).map_err(|err| err.to_string());
        assert_eq!(words, Err(refused.to_owned()), "{what}");
    }
    let no_codestream = missing_tiles(&[], 1).map_err(|err| err.to_string());
    assert_eq!(no_codestream, Err(HEADER_ASTRAY.to_owned()));
}

/// The [`samples`] of an image as a JP2 whose colour box holds this profile.
fn in_colours_of(profile: &[u8], (channels, bits): (u8, u8)) -> Vec<u8> {
    let stream = lossless(
        TILED,
        (channels, bits),
        &j2k::J2kLosslessEncodeOptions::default(),
    );
    let options =
        j2k::J2kFileWrapOptions::jp2().with_color(j2k::J2kFileColorSpec::IccProfile(profile));
    j2k::wrap_j2k_codestream(&stream, options).expect("the codestream is wrapped")
}

/// Samples of an image of this `size` as a PNG with this profile, the higher
/// byte of each first.
fn png_twin(profile: &[u8], size: (u32, u32), (channels, bits): (u8, u8), data: &[u8]) -> Vec<u8> {
    let mut info = png::Info::with_size(size.0, size.1);
    info.color_type = if channels == 1 {
        png::ColorType::Grayscale
    } else {
        png::ColorType::Rgb
    };
    if bits == 16 {
        info.bit_depth = png::BitDepth::Sixteen;
    }
    info.icc_profile = Some(profile.to_vec().into());
    let mut file = Vec::new();
    png::Encoder::with_info(&mut file, info)
        .and_then(png::Encoder::write_header)
        .and_then(|mut writer| writer.write_image_data(data))
        .expect("the picture encodes");
    file
}

/// The samples that a `codestream` of [`TILED`] stores at the level halved so
/// many times, of this `size`, the higher byte of each first.
fn stored_at(
    codestream: &[u8],
    halvings: u8,
    size: (u32, u32),
    (channels, bits): (u8, u8),
) -> Vec<u8> {
    let format = match (channels, bits) {
        (1, 8) => PixelFormat::Gray8,
        (1, _) => PixelFormat::Gray16,
        (_, 8) => PixelFormat::Rgb8,
        _ => PixelFormat::Rgb16,
    };
    let bytes = [size.0, channels.into(), bits.div_ceil(8).into()];
    let row = bytes.into_iter().product::<u32>();
    let whole = row.checked_mul(size.1).expect("it is small");
    let mut stored = vec![0; usize::try_from(whole).expect("it is small")];
    J2kDecoder::new(codestream)
        .expect("the codestream parses")
        .decode_region_scaled_pow2_into(
            &mut J2kScratchPool::new(),
            &mut stored,
            usize::try_from(row).expect("it is small"),
            format,
            Rect::full(TILED),
            halvings,
        )
        .expect("the level decodes");
    if bits == 16 {
        for pair in stored.as_chunks_mut::<2>().0 {
            pair.reverse();
        }
    }
    stored
}

#[rstest]
fn a_jp2_is_served_in_the_colours_its_profile_states(
    #[values(1, 3)] channels: u8,
    #[values(8, 16)] bits: u8,
    #[values(0, 1)] halvings: u8,
) {
    let (model, profile) = if channels == 1 {
        (Model::Gray, ColorProfile::new_gray_with_gamma(1.8))
    } else {
        (Model::Rgb, ColorProfile::new_display_p3())
    };
    let stated = encoded(&profile);
    let kind = (channels, bits);
    let file = in_colours_of(&stated, kind);
    let codestream = codestream_of(&file).expect("it has one").to_vec();
    let mut master = Jp2Master::new(file, &Engine::default()).expect("the master opens");
    assert_eq!(master.colour(), Some(description(&profile).as_str()));
    let level = master
        .ladder
        .level(halvings.into())
        .expect("it has the level");
    let size = (level.width, level.height);
    let data = stored_at(&codestream, halvings, size, kind);
    let twin = png_twin(&stated, size, kind, &data);
    let (right, most) = converted_by_vips(("in.png", &twin), model, bits == 16);
    let all = CropRect {
        x: 0,
        y: 0,
        width: nonzero(TILED.0),
        height: nonzero(TILED.1),
    };
    let made = master
        .decode_crop(all, (nonzero(size.0), nonzero(size.1)))
        .expect("the level decodes");
    assert_near("a JP2", &made, &right, most);
}

/// A profile that is sRGB, and one that is cut short, leave the samples as they
/// are in a file with no profile.
#[test]
fn a_jp2_that_is_srgb_or_has_no_sound_profile_is_served_as_it_is_stored() {
    let stream = lossless(TILED, (3, 8), &j2k::J2kLosslessEncodeOptions::default());
    let plain = wrapped(&stream, j2k::J2kBlockCodingMode::Classic);
    let opened = |file| Jp2Master::new(file, &Engine::default()).expect("the master opens");
    let right = whole(&mut opened(plain));
    let srgb = encoded(&ColorProfile::new_srgb());
    let mut sound = opened(in_colours_of(&srgb, (3, 8)));
    assert_eq!(whole(&mut sound), right);
    assert_eq!(sound.advisories(), []);
    let mut cut = encoded(&ColorProfile::new_display_p3());
    cut.truncate(200);
    let mut broken = opened(in_colours_of(&cut, (3, 8)));
    assert_eq!(whole(&mut broken), right);
    assert_eq!(
        advice_of(&broken).what,
        "the colour profile cannot be read, and the master is served as sRGB (Invalid ICC profile)"
    );
}

/// The profile goes, and no other byte of the file.
#[test]
fn a_profile_is_replaced_in_its_own_box_alone() {
    let profile = encoded(&ColorProfile::new_display_p3());
    let file = in_colours_of(&profile, (3, 8));
    let mut replaced = file.clone();
    replace_profile(&mut replaced, Model::Rgb);
    let start = file
        .windows(4)
        .position(|name| name == b"colr")
        .expect("it has the box")
        .saturating_add(4);
    let own = start..start.saturating_add(7);
    let changed = file.iter().zip(&replaced).enumerate();
    assert!(
        changed
            .filter(|(_, (before, after))| before != after)
            .all(|(place, _)| own.contains(&place))
    );
    assert_eq!(replaced.get(own), Some(&[1, 0, 0, 0, 0, 0, 16][..]));
}
