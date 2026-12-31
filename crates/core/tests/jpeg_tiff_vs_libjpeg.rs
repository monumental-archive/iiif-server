// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! JPEG-in-TIFF pyramids, subsampled YCbCr among them, and plain JPEGs in
//! arithmetic coding, compared with libvips/libjpeg golden decodes of the
//! same files.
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

use iiif_core::codec::{Master as _, TiffPyramid};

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
    /// spells them.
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
    Ok(TiffPyramid::open(file)?)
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

#[test]
fn an_arithmetic_coded_jpeg_decodes_to_libjpegs_pixels() {
    for name in ["rgb_arithmetic", "rgb_arithmetic_progressive"] {
        let answer = serve(&format!("{name}.jpg"), "full/max/0/default.png")
            .expect("the master is served whole");
        let (info, samples) = decode_png(io::Cursor::new(answer)).expect("the answer is a PNG");
        let (header, golden) =
            read_ppm(&format!("{name}_libjpeg.ppm")).expect("the golden is a PPM");
        assert_eq!(header, ["P6", "512", "384", "255"], "{name}: golden header");
        assert_eq!((info.width, info.height), (512, 384), "{name}");
        let (_, largest) = difference(&samples, &golden).expect("there are samples");
        assert_eq!(largest, 0, "{name} differs from libjpeg");
    }
}
