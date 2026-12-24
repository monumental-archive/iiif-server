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
    for (needed, size) in [
        (1.0_f64, (256, 128)),
        (1.99_f64, (256, 128)),
        (2.0_f64, (128, 64)),
        (3.99_f64, (128, 64)),
        (4.0_f64, (64, 32)),
        (8.0_f64, (32, 16)),
        // The codestream has no fifth level.
        (1_000.0_f64, (32, 16)),
    ] {
        let raster = master.decode_crop(crop, needed).expect("the crop decodes");
        assert_eq!((raster.width(), raster.height()), size, "needed {needed}");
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
        master.decode_crop(whole, 1.0).expect("the crop decodes"),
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
                "Jp2Master {{ width: 1024, height: 768, output: (Rgb8, Rgb8), \
                resolution_levels: 4, tile: (512, 512), parallelism: {parallelism}, .. }}"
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
        master.width = width;
        master.height = 2000;
        master.resolution_levels = resolution_levels;
        assert_eq!(
            master.advisories(),
            expected,
            "{width}×2000, {resolution_levels} levels"
        );
    }
}
