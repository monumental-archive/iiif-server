// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! JPEG-in-TIFF pyramids, subsampled YCbCr among them, plain JPEGs in
//! arithmetic coding, and TIFFs whose tiles are in it, progressive or
//! lossless, compared with libvips/libjpeg golden decodes of the same files.
//!
//! `tests/fixtures/PROVENANCE.md` records how the masters and goldens
//! were made.

#[path = "support/golden.rs"]
pub mod golden;
#[path = "support/png_image.rs"]
pub mod png_image;
#[path = "support/serving.rs"]
pub mod serving;

use core::{error::Error, num::NonZeroU32};
use std::{fs::File, io};

use iiif_core::{
    codec::{Master as _, TiffPyramid},
    colour::Engine,
};
use rstest::rstest;

use crate::{
    golden::{difference, fixture_path, read_ppm},
    png_image::decode_png,
    serving::serve,
};

/// A master, and its regions decoded beside their goldens.
struct Comparison {
    dimensions: (u32, u32),
    levels: usize,
    regions: Vec<Region>,
}

struct Region {
    /// The variant, `x`, `y`, width and height, as the golden's file name
    /// spells them, or the file name of a master served whole.
    name: String,
    size: (u32, u32),
    golden_header: [String; 4],
    /// The mean and the largest absolute difference of a sample.
    difference: (f64, u8),
}

/// # Errors
///
/// The master is missing, or is not a pyramid.
fn open_variant(variant: &str) -> Result<TiffPyramid<File>, Box<dyn Error>> {
    let file = File::open(fixture_path(&format!("jpeg_tiff_{variant}.tif")))?;
    Ok(TiffPyramid::open(file, &Engine::default())?)
}

/// Decode two regions of a master and compare each with its golden.
///
/// # Errors
///
/// A fixture is missing, or a region does not decode.
fn compare_variant(variant: &str) -> Result<Comparison, Box<dyn Error>> {
    let mut tiff = open_variant(variant)?;
    let mut regions = Vec::new();
    for (x, y, width, height) in [(192, 192, 384, 384), (0, 0, 256, 256)] {
        let raster = tiff.decode_region(
            0,
            x,
            y,
            NonZeroU32::new(width).ok_or("an empty region")?,
            NonZeroU32::new(height).ok_or("an empty region")?,
        )?;
        let name = format!("{variant}_{x}_{y}_{width}_{height}");
        let (golden_header, golden) = read_ppm(&format!("jpeg_tiff_libjpeg_{name}.ppm"))?;
        regions.push(Region {
            name,
            size: (raster.width(), raster.height()),
            golden_header,
            difference: difference(raster.data(), &golden).ok_or("an empty region")?,
        });
    }
    let (width, height) = tiff.dimensions();
    Ok(Comparison {
        dimensions: (width.get(), height.get()),
        levels: tiff.describe().sizes.len(),
        regions,
    })
}

fn assert_close(comparison: &Comparison, max_mean: f64, max_peak: u8) {
    assert_eq!(comparison.dimensions, (2048, 1536), "master dimensions");
    assert!(comparison.levels >= 3, "pyramid expected");
    for region in &comparison.regions {
        let name = &region.name;
        let (width, height) = region.size;
        assert_eq!(
            region.golden_header,
            ["P6", &width.to_string(), &height.to_string(), "255"],
            "{name}: golden header"
        );
        let (mean, max) = region.difference;
        assert!(
            mean <= max_mean,
            "{name}: mean error {mean} exceeds {max_mean}"
        );
        assert!(
            max <= max_peak,
            "{name}: max error {max} exceeds {max_peak}"
        );
    }
}

#[test]
fn ycbcr_444_matches_libjpeg_golden() {
    // Same JPEG bitstream, two conformant decoders: tiny rounding skew
    // only.
    let comparison = compare_variant("ycbcr444").expect("the master and its goldens decode");
    assert_close(&comparison, 0.51, 2);
}

#[test]
fn ycbcr_420_subsampled_matches_libjpeg_golden() {
    // Chroma upsampling filters legitimately differ between decoders
    // (fancy vs linear); the tolerance covers filter skew, not decode
    // bugs — a wrong-stride or wrong-plane bug produces errors two
    // orders of magnitude larger.
    let comparison = compare_variant("ycbcr420").expect("the master and its goldens decode");
    assert_close(&comparison, 0.8, 16);
}

#[test]
fn full_level_decodes_at_native_size() {
    let mut tiff = open_variant("ycbcr420").expect("the master is a pyramid");
    let raster = tiff
        .decode_region(
            0,
            0,
            0,
            NonZeroU32::new(2048).expect("not zero"),
            NonZeroU32::new(1536).expect("not zero"),
        )
        .expect("the level decodes");
    assert_eq!((raster.width(), raster.height()), (2048, 1536));
}

/// Serve a master whole, and compare it with its golden.
///
/// # Errors
///
/// The master is not served, or the golden is missing.
fn compare_whole(master: &str, golden: &str) -> Result<Region, Box<dyn Error>> {
    let answer = serve(master, "full/max/0/default.png")?;
    let (info, samples) = decode_png(io::Cursor::new(answer))?;
    let (golden_header, wanted) = read_ppm(golden)?;
    Ok(Region {
        name: master.to_owned(),
        size: (info.width, info.height),
        golden_header,
        difference: difference(&samples, &wanted).ok_or("an empty picture")?,
    })
}

/// Check that a master has the pixels of its golden, whose header is this one.
fn assert_exact(whole: &Region, header: [&str; 4]) {
    let name = &whole.name;
    assert_eq!(whole.golden_header, header, "{name}");
    let [_, width, height, _] = header;
    let (served_width, served_height) = whole.size;
    assert_eq!(
        [served_width.to_string(), served_height.to_string()],
        [width, height],
        "{name}"
    );
    let (_, largest) = whole.difference;
    assert_eq!(largest, 0, "{name}: the largest difference of a sample");
}

#[rstest]
#[case::sequential("rgb_arithmetic.jpg", "rgb_arithmetic_libjpeg.ppm")]
#[case::progressive(
    "rgb_arithmetic_progressive.jpg",
    "rgb_arithmetic_progressive_libjpeg.ppm"
)]
fn an_arithmetic_coded_jpeg_decodes_to_libjpegs_pixels(#[case] master: &str, #[case] golden: &str) {
    let whole = compare_whole(master, golden).expect("the master is served whole");
    assert_exact(&whole, ["P6", "512", "384", "255"]);
}

#[rstest]
#[case::sequential("jpeg_tiff_arithmetic.tif", "jpeg_tiff_libvips_arithmetic.ppm")]
#[case::progressive(
    "jpeg_tiff_arithmetic_progressive.tif",
    "jpeg_tiff_libvips_arithmetic_progressive.ppm"
)]
fn a_tiff_of_arithmetic_tiles_decodes_to_libvips_pixels(
    #[case] master: &str,
    #[case] golden: &str,
) {
    let whole = compare_whole(master, golden).expect("the master is served whole");
    assert_exact(&whole, ["P6", "512", "384", "255"]);
}

#[test]
fn a_tiff_of_progressive_tiles_decodes_to_libvips_pixels() {
    let whole = compare_whole(
        "jpeg_tiff_progressive.tif",
        "jpeg_tiff_libvips_progressive.ppm",
    )
    .expect("the master is served whole");
    assert_exact(&whole, ["P6", "512", "384", "255"]);
}

/// Nothing in the JPEG of the RGB one says that it is not luma and chroma: the
/// TIFF's tag does.
#[rstest]
#[case::gray(
    "jpeg_tiff_lossless_gray.tif",
    "jpeg_tiff_libvips_lossless_gray.pgm",
    "P5"
)]
#[case::rgb(
    "jpeg_tiff_lossless_rgb.tif",
    "jpeg_tiff_libvips_lossless_rgb.ppm",
    "P6"
)]
fn a_tiff_of_lossless_tiles_decodes_to_libvips_pixels(
    #[case] master: &str,
    #[case] golden: &str,
    #[case] magic: &str,
) {
    let whole = compare_whole(master, golden).expect("the master is served whole");
    assert_exact(&whole, [magic, "64", "48", "255"]);
}
