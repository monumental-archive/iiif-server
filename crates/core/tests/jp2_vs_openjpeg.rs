// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Large tiled pyramidal JP2s, decoded by `j2k` and compared with
//! `OpenJPEG` golden decodes of the same files, the pyramid structure
//! `info.json` is built from, and the other kinds of JP2 in the design
//! spec's matrix, a JPH file and the bare codestreams, as the server answers
//! with them. Then the JP2s the server writes, decoded by both.
//!
//! `tests/fixtures/PROVENANCE.md` records how the masters and goldens
//! were made.

#[path = "support/golden.rs"]
pub mod golden;
#[path = "support/png_image.rs"]
pub mod png_image;
#[path = "support/serving.rs"]
pub mod serving;

use core::error::Error;
use std::{fs, io, process::Command};

use iiif_core::{
    codec::{DEFAULT_MAX_DECODE_PIXELS, open_master},
    colour::Engine,
};
use j2k::{
    Downscale, J2kDecoder, J2kEncodeValidation, J2kScratchPool, J2kToHtj2kOptions, PixelFormat,
    Rect, recode_j2k_to_htj2k_lossless,
};
use tempfile::TempDir;

use crate::{
    golden::{difference, fixture_path, read_ppm},
    png_image::decode_png,
    serving::{fixture, serve},
};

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
    // OpenJPEG was asked for six resolutions (five DWT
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

/// Every pixel of the fixture `name`, as the server answers with them.
///
/// # Errors
///
/// The fixture is not served, or the answer is not a PNG.
fn served(name: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    let ([_, _], samples) = answered(name, "full/max")?;
    Ok(samples)
}

/// The answer to a region and size, `asked`, of the fixture `name`: its
/// width and height, and its samples.
///
/// # Errors
///
/// The fixture is not served, or the answer is not a PNG.
fn answered(name: &str, asked: &str) -> Result<([u32; 2], Vec<u8>), Box<dyn Error>> {
    let answer = serve(name, &format!("{asked}/0/default.png"))?;
    let (info, samples) = decode_png(io::Cursor::new(answer))?;
    Ok(([info.width, info.height], samples))
}

#[test]
fn a_gray_master_is_served_as_openjpeg_decodes_it() {
    let (header, golden) = read_ppm("jp2_openjpeg_gray.pgm").expect("the golden is a PGM");
    assert_eq!(header, ["P5", "128", "96", "255"]);
    let ours = served("jp2_gray.jp2").expect("the master is served");
    assert_eq!(difference(&ours, &golden).map(|(_, max)| max), Some(0));
}

#[test]
fn a_16_bit_master_is_served_as_openjpegs_decode_rounded_to_8() {
    let (header, golden) = read_ppm("jp2_openjpeg_rgb16.ppm").expect("the golden is a PPM");
    assert_eq!(header, ["P6", "128", "96", "65535"]);
    let (samples, _) = golden.as_chunks();
    // 65535 is 257 times 255, and half of 257 rounds to nearest.
    let rounded: Vec<u8> = samples
        .iter()
        .map(|sample| u32::from(u16::from_be_bytes(*sample)).saturating_add(128))
        .filter_map(|sample| sample.checked_div(257)?.try_into().ok())
        .collect();
    let ours = served("jp2_rgb16.jp2").expect("the master is served");
    assert_eq!(difference(&ours, &rounded).map(|(_, max)| max), Some(0));
}

#[test]
fn a_subsampled_master_is_served_as_openjpeg_decodes_it() {
    let (header, golden) = read_ppm("jp2_openjpeg_subsampled.ppm").expect("the golden is a PPM");
    assert_eq!(header, ["P6", "128", "96", "255"]);
    let ours = served("jp2_subsampled.jp2").expect("the master is served");
    let (mean, max) = difference(&ours, &golden).expect("the image has samples");
    // Irreversible, as the lossy masters above are.
    assert!(mean <= 0.5_f64, "mean error {mean}");
    assert!(max <= 1, "max error {max}");
}

#[test]
fn a_palette_master_is_served_as_openjpeg_decodes_it() {
    let (header, golden) = read_ppm("jp2_openjpeg_palette.ppm").expect("the golden is a PPM");
    assert_eq!(header, ["P6", "128", "96", "255"]);
    let ours = served("jp2_palette.jp2").expect("the master is served");
    assert_eq!(difference(&ours, &golden).map(|(_, max)| max), Some(0));
}

#[test]
fn a_master_of_33_quality_layers_is_served_as_openjpeg_decodes_it() {
    let bytes = fixture_bytes("33_layers").expect("the master is readable");
    let (header, theirs) = decoded_by_openjpeg(&bytes).expect("the JP2 decodes in OpenJPEG");
    assert_eq!(header, ["P6", "256", "192", "255"]);
    let (size, ours) = answered("jp2_33_layers.jp2", "full/max").expect("the master is served");
    assert_eq!(size, [256, 192]);
    assert!(ours == theirs, "every sample is OpenJPEG's");
}

#[test]
fn a_codestream_and_a_jph_are_served_as_openjpeg_decodes_them() {
    for name in [
        "j2k_lossless.j2c",
        "htj2k_lossless.jhc",
        "htj2k_lossless.jph",
    ] {
        let bytes = fs::read(fixture_path(name)).expect("the master is readable");
        let (header, theirs) = decoded_by_openjpeg(&bytes).expect("it decodes in OpenJPEG");
        assert_eq!(header, ["P6", "1024", "768", "255"], "{name}");
        let (size, ours) = answered(name, "full/max").expect("the master is served");
        assert_eq!(size, [1024, 768], "{name}");
        assert!(ours == theirs, "{name}: every sample is OpenJPEG's");
    }
}

/// The mean and the largest difference of a sample between the answer to a
/// region and size, `asked`, of the fixture `name` and the golden decode
/// `golden`.
///
/// # Errors
///
/// The answer or the golden cannot be read, or they are not of one size.
fn compared(name: &str, asked: &str, golden: &str) -> Result<(f64, u8), Box<dyn Error>> {
    let ([width, height], ours) = answered(name, asked)?;
    let (header, samples) = read_ppm(golden)?;
    if header != ["P6", &width.to_string(), &height.to_string(), "255"] {
        return Err(format!("{width} by {height} is served, not {header:?}").into());
    }
    Ok(difference(&ours, &samples).ok_or("an empty answer")?)
}

#[test]
fn a_master_subsampled_throughout_is_served_at_its_own_size() {
    for (asked, golden) in [
        ("full/max", "jp2_openjpeg_half_sampled.ppm"),
        ("full/64,48", "jp2_openjpeg_half_sampled_r1.ppm"),
    ] {
        let (_, max) = compared("jp2_half_sampled.jp2", asked, golden).expect("one size");
        assert_eq!(max, 0, "{asked}");
    }
}

#[test]
fn a_master_off_the_grids_origin_is_served_as_openjpeg_decodes_it() {
    // The half level is a pixel short of the size halved and rounded up.
    for (asked, golden) in [
        ("full/max", "jp2_openjpeg_corner_1_1.ppm"),
        ("full/127,95", "jp2_openjpeg_corner_1_1_r1.ppm"),
    ] {
        let (_, max) = compared("jp2_corner_1_1.jp2", asked, golden).expect("one size");
        assert_eq!(max, 0, "{asked}");
    }
}

#[test]
fn a_corner_that_leaves_the_levels_their_sizes_moves_nothing() {
    for (asked, golden) in [
        ("full/max", "jp2_openjpeg_corner_5_7.ppm"),
        ("full/128,96", "jp2_openjpeg_corner_5_7_r1.ppm"),
    ] {
        let (_, max) = compared("jp2_corner_5_7.jp2", asked, golden).expect("one size");
        assert_eq!(max, 0, "{asked}");
    }
}

#[test]
fn a_column_with_no_pixel_at_half_size_is_served_the_first() {
    // The first column is before the half level's first, as its grid lies.
    let (header, golden) = read_ppm("jp2_openjpeg_corner_1_1_r1.ppm").expect("the golden is a PPM");
    assert_eq!(header, ["P6", "127", "95", "255"]);
    let first: Vec<u8> = golden
        .chunks(127 * 3)
        .filter_map(|row| row.first_chunk::<3>())
        .flatten()
        .copied()
        .collect();
    let (size, column) =
        answered("jp2_corner_1_1.jp2", "0,0,1,191/1,95").expect("the column is served");
    assert_eq!(size, [1, 95]);
    assert_eq!(column, first);
}

#[test]
fn a_subsampled_master_is_served_from_the_levels_read_right() {
    // At 2,2 the chroma's first sample is the image's first pixel at full
    // size alone, and at 8,8 it is at every level. The decoders turn Y'CbCr
    // to RGB each in its own arithmetic: they differ by as much on the same
    // picture with its corner at 0,0.
    for (master, asked, golden, max_peak) in [
        ("corner_2_2", "full/max", "corner_2_2", 1),
        ("corner_8_8", "full/max", "corner_8_8", 1),
        ("corner_8_8", "full/128,96", "corner_8_8_r1", 6),
        ("corner_8_8", "full/64,48", "corner_8_8_r2", 1),
    ] {
        let (mean, max) = compared(
            &format!("jp2_subsampled_{master}.jp2"),
            asked,
            &format!("jp2_openjpeg_subsampled_{golden}.ppm"),
        )
        .expect("one size");
        assert!(mean <= 0.5_f64, "{golden}: mean error {mean}");
        assert!(max <= max_peak, "{golden}: max error {max}");
    }
    for (master, factors, sizes) in [
        ("corner_2_2", &[1][..], &[256][..]),
        ("corner_8_8", &[1, 2, 4], &[64, 128, 256]),
    ] {
        let file = fixture(&format!("jp2_subsampled_{master}.jp2")).expect("it is committed");
        let described = open_master(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
            .expect("the master opens")
            .describe();
        let widths: Vec<_> = described.sizes.iter().map(|size| size.width).collect();
        assert_eq!(widths, sizes, "{master}");
        let stated: Vec<_> = described
            .tiles
            .iter()
            .map(|tiles| tiles.scale_factors.as_slice())
            .collect();
        assert_eq!(stated, [factors], "{master}");
    }
}

/// The JP2 `encoded` as this server's decoder reads it: its width, height and
/// samples, gray or RGB as it has one channel or three.
///
/// # Errors
///
/// The bytes are not a JP2 the decoder accepts.
fn decoded_here(encoded: &[u8]) -> Result<([u32; 2], Vec<u8>), Box<dyn Error>> {
    let mut decoder = J2kDecoder::new(encoded)?;
    let (width, height) = decoder.info().dimensions;
    let (channels, format) = match decoder.info().components {
        1 => (1, PixelFormat::Gray8),
        _ => (3, PixelFormat::Rgb8),
    };
    let stride = usize::try_from(width)?
        .checked_mul(channels)
        .ok_or("the row is too large")?;
    let size = stride
        .checked_mul(usize::try_from(height)?)
        .ok_or("the image is too large")?;
    let mut samples = vec![0; size];
    decoder.decode_into(&mut samples, stride, format)?;
    Ok(([width, height], samples))
}

/// The JP2, JPH or codestream `encoded` as `opj_decompress` reads it: the
/// header of the PPM or PGM it writes, and the samples.
///
/// # Errors
///
/// The command does not run or refuses the file.
fn decoded_by_openjpeg(encoded: &[u8]) -> Result<([String; 4], Vec<u8>), Box<dyn Error>> {
    let scratch = TempDir::new()?;
    let (input, output) = (
        scratch.path().join("in.jp2"),
        scratch.path().join("out.pnm"),
    );
    fs::write(&input, encoded)?;
    let ran = Command::new("opj_decompress")
        .arg("-i")
        .arg(&input)
        .arg("-o")
        .arg(&output)
        .output()?;
    if !ran.status.success() {
        return Err(String::from_utf8_lossy(&ran.stderr).into());
    }
    read_ppm(&output.to_string_lossy())
}

/// Compare the JP2 answers of the fixture `name` with the PNG of the same
/// requests, as they decode here and in `OpenJPEG`, whose file starts with
/// `magic`.
///
/// # Errors
///
/// An answer cannot be read, or a JP2 does not decode to its PNG.
fn jp2_is_the_png(name: &str, magic: &str) -> Result<(), Box<dyn Error>> {
    for size in [
        // One tile, and one whole.
        "^600,500",
        "^1024,1024",
        // Four tiles, three of them a single pixel wide, high or both.
        "^1025,1025",
        // The largest output of the server's default limits.
        "^6688,5016",
    ] {
        let request = format!("full/{size}");
        let ([width, height], pixels) = answered(name, &request)?;
        let jp2 = serve(name, &format!("{request}/0/default.jp2"))?;

        let (dimensions, ours) = decoded_here(&jp2)?;
        if dimensions != [width, height] {
            return Err(format!("{size}: {dimensions:?} here, not {width} by {height}").into());
        }
        if ours != pixels {
            return Err(format!("{size}: other pixels, decoded here").into());
        }

        let (header, theirs) = decoded_by_openjpeg(&jp2)?;
        if header != [magic, &width.to_string(), &height.to_string(), "255"] {
            return Err(format!("{size}: {header:?} in OpenJPEG").into());
        }
        if theirs != pixels {
            return Err(format!("{size}: other pixels, decoded by OpenJPEG").into());
        }
    }
    Ok(())
}

#[test]
fn a_colour_jp2_decodes_to_the_png_here_and_in_openjpeg() {
    jp2_is_the_png("rgb_pyramid.tif", "P6").expect("each JP2 is its PNG");
}

#[test]
fn a_gray_jp2_decodes_to_the_png_here_and_in_openjpeg() {
    jp2_is_the_png("layout_gray16.tif", "P5").expect("each JP2 is its PNG");
}
