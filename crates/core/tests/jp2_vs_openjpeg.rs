// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Large tiled pyramidal JP2s, decoded by `j2k` and compared with
//! `OpenJPEG` golden decodes of the same files, and the pyramid structure
//! `info.json` is built from.
//!
//! `tests/fixtures/PROVENANCE.md` records how the masters and goldens
//! were made.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

#[path = "support/golden.rs"]
pub mod golden;

use core::error::Error;
use std::{fs, io};

use j2k::{
    Downscale, J2kDecoder, J2kEncodeValidation, J2kScratchPool, J2kToHtj2kOptions, PixelFormat,
    Rect, recode_j2k_to_htj2k_lossless,
};

use crate::golden::{difference, fixture_path, read_ppm};

/// # Errors
///
/// The master is missing.
fn fixture_bytes(variant: &str) -> io::Result<Vec<u8>> {
    fs::read(fixture_path(&format!("jp2_{variant}.jp2")))
}

/// Decode the 512×512 region at `x`, `y` as RGB.
///
/// # Errors
///
/// The bytes are not a codestream the decoder accepts.
fn decode_region(bytes: &[u8], (x, y): (u32, u32)) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut decoder = J2kDecoder::new(bytes)?;
    let mut pool = J2kScratchPool::new();
    let mut samples = vec![0; 512 * 512 * 3];
    let region = Rect {
        x,
        y,
        w: 512,
        h: 512,
    };
    decoder.decode_region_into(&mut pool, &mut samples, 512 * 3, PixelFormat::Rgb8, region)?;
    Ok(samples)
}

#[test]
fn metadata_exposes_pyramid_structure() {
    let bytes = fixture_bytes("lossless").expect("the master is readable");
    let decoder = J2kDecoder::new(&bytes).expect("the master parses");
    let info = decoder.info();
    assert_eq!(info.dimensions, (8192, 8192));
    assert_eq!(info.components, 3);
    assert_eq!(info.bit_depth, 8);
    // opj_compress -n 6 requests six resolutions (five DWT
    // decompositions); j2k reports exactly that. This is the info.json
    // `sizes`/`tiles` source — no hand-rolled SIZ/COD parse needed.
    assert_eq!(info.resolution_levels, 6);
    let tiles = info.tile_layout.as_ref().expect("a tiled codestream");
    assert_eq!((tiles.tile_width, tiles.tile_height), (1024, 1024));
}

#[test]
fn lossless_region_is_bit_exact_vs_openjpeg() {
    let bytes = fixture_bytes("lossless").expect("the master is readable");
    let ours = decode_region(&bytes, (3072, 2560)).expect("the region decodes");
    let (header, golden) =
        read_ppm("jp2_openjpeg_lossless_region.ppm").expect("the golden is a PPM");
    assert_eq!(header, ["P6", "512", "512", "255"]);
    let (_, max) = difference(&ours, &golden).expect("the region has samples");
    assert_eq!(max, 0, "reversible 5/3 must be bit-exact across decoders");
}

#[test]
fn lossy_region_matches_openjpeg() {
    let bytes = fixture_bytes("lossy").expect("the master is readable");
    let ours = decode_region(&bytes, (3072, 2560)).expect("the region decodes");
    let (header, golden) = read_ppm("jp2_openjpeg_lossy_region.ppm").expect("the golden is a PPM");
    assert_eq!(header, ["P6", "512", "512", "255"]);
    let (mean, max) = difference(&ours, &golden).expect("the region has samples");
    // Irreversible 9/7 permits small cross-decoder float skew — never
    // structural error.
    assert!(mean <= 0.5_f64, "mean error {mean}");
    assert!(max <= 4, "max error {max}");
}

#[test]
fn region_at_scale_matches_reduced_resolution_golden() {
    // Reversible decode is exact at reduced resolution too; irreversible
    // permits the skew it permits at full resolution.
    for (variant, max_mean, max_peak) in [("lossless", 0.0_f64, 0), ("lossy", 0.5_f64, 4)] {
        let bytes = fixture_bytes(variant).expect("the master is readable");
        let mut decoder = J2kDecoder::new(&bytes).expect("the master parses");
        let mut pool = J2kScratchPool::new();
        let mut samples = vec![0; 2048 * 2048 * 3];
        decoder
            .decode_region_scaled_into(
                &mut pool,
                &mut samples,
                2048 * 3,
                PixelFormat::Rgb8,
                Rect {
                    x: 0,
                    y: 0,
                    w: 8192,
                    h: 8192,
                },
                Downscale::Quarter,
            )
            .expect("the image decodes at a quarter");
        let (header, golden) =
            read_ppm(&format!("jp2_openjpeg_{variant}_r2.ppm")).expect("the golden is a PPM");
        assert_eq!(header, ["P6", "2048", "2048", "255"]);
        let (mean, max) = difference(&samples, &golden).expect("the image has samples");
        assert!(mean <= max_mean, "{variant}: mean error {mean}");
        assert!(max <= max_peak, "{variant}: max error {max}");
    }
}

#[test]
fn htj2k_recode_then_decode_matches_golden() {
    // HTJ2K arrives free with j2k: recode a classic lossless master to
    // HT (lossless), decode the same region, compare to the same OpenJPEG
    // golden — three-way agreement classic/HT/opj. The 4096² master is
    // used because full-image recode of the 8192² one exceeds j2k's
    // 512 MiB host-allocation cap (finding recorded in docs/spikes/).
    let bytes = fixture_bytes("lossless4k").expect("the master is readable");
    // The built-in round-trip validation rejects images this large; this
    // test IS the external validation (it decodes the result and compares
    // to the OpenJPEG golden).
    let mut options = J2kToHtj2kOptions::default();
    options.validation = J2kEncodeValidation::External;
    let recoded =
        recode_j2k_to_htj2k_lossless(&bytes, options).expect("the master recodes to HTJ2K");
    let ours = decode_region(&recoded.bytes, (1024, 1024)).expect("the HTJ2K region decodes");
    let (header, golden) =
        read_ppm("jp2_openjpeg_lossless4k_region.ppm").expect("the golden is a PPM");
    assert_eq!(header, ["P6", "512", "512", "255"]);
    let (_, max) = difference(&ours, &golden).expect("the region has samples");
    assert_eq!(max, 0, "lossless HT recode must stay bit-exact");
}
