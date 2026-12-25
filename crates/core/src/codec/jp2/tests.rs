// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What a JP2 master decides from its header: the decoder's output, the
//! resolution level a request is decoded at, and its advice.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

use super::*;
use crate::{encode::encode, grammar::Format, image::Picture};

/// The committed JP2 master: 1024×768 RGB in 512 px tiles, at four
/// resolution levels.
const PYRAMID: &[u8] = include_bytes!("../../../../../tests/fixtures/rgb_pyramid.jp2");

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
            ladder_of(width, height, resolution_levels).reduced.len(),
            reduced,
            "{width}\u{d7}{height}, {resolution_levels} levels"
        );
    }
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
        Jp2Master::new(encoded.codestream)
            .map(|master| master.dimensions())
            .map_err(|err| err.to_string()),
        Err("unsupported master: 2-component JP2 is not yet in the supported matrix".to_owned())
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
                "Jp2Master {{ ladder: {:?}, output: (Rgb8, Rgb8), tile: (512, 512), \
                parallelism: {parallelism}, .. }}",
                ladder_of(1024, 768, 4)
            )
        );
    }
}

#[test]
fn only_a_large_master_without_a_pyramid_is_advised_to_grow_one() {
    let advice = "large JP2 with a single resolution level: zoomed-out requests decode the \
        full image. Re-encode with resolution levels, e.g.: opj_compress -n 6";
    for (width, resolution_levels, expected) in [
        (2001, 1, vec![advice.to_owned()]),
        // Four million pixels exactly are not yet large.
        (2000, 1, vec![]),
        (2001, 2, vec![]),
    ] {
        let mut master = pyramid().expect("the master opens");
        master.ladder = ladder_of(width, 2000, resolution_levels);
        assert_eq!(
            master.advisories(),
            expected,
            "{width}×2000, {resolution_levels} levels"
        );
    }
}
