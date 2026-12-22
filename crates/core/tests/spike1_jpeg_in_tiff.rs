// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! SPIKE 1 (M0): JPEG-in-TIFF pyramid correctness, especially subsampled
//! YCbCr, against libvips/libjpeg golden decodes of the same files.
//!
//! Requires generated fixtures: `scripts/gen_spike1.sh`.
//! Ignored by default so `cargo test` stays hermetic; the spike runner
//! executes with `--ignored`.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

#[path = "support/golden.rs"]
pub mod golden;

use core::{error::Error, time::Duration};
use std::{fs::File, time::Instant};

use iiif_core::codec::{Master as _, TiffPyramid};

use crate::golden::{difference, generated, read_ppm};

/// A generated master, and its regions decoded beside their goldens.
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
    elapsed: Duration,
}

/// # Errors
///
/// The generated master is missing, or is not a pyramid.
fn open_variant(variant: &str) -> Result<TiffPyramid<File>, Box<dyn Error>> {
    let file = File::open(generated(&format!("spike1_{variant}.tif")))?;
    Ok(TiffPyramid::open(file)?)
}

/// Decode two regions of a generated master and compare each with its
/// golden.
///
/// # Errors
///
/// A generated file is missing, or a region does not decode.
fn compare_variant(variant: &str) -> Result<Comparison, Box<dyn Error>> {
    let mut tiff = open_variant(variant)?;
    let mut regions = Vec::new();
    for (x, y, width, height) in [(192, 192, 384, 384), (0, 0, 256, 256)] {
        let started = Instant::now();
        let raster = tiff.decode_region(0, x, y, width, height)?;
        let elapsed = started.elapsed();
        let name = format!("{variant}_{x}_{y}_{width}_{height}");
        let (golden_header, golden) = read_ppm(&format!("spike1_golden_{name}.ppm"))?;
        regions.push(Region {
            name,
            size: (raster.width(), raster.height()),
            golden_header,
            difference: difference(raster.data(), &golden).ok_or("an empty region")?,
            elapsed,
        });
    }
    Ok(Comparison {
        dimensions: tiff.dimensions(),
        levels: tiff.levels().len(),
        regions,
    })
}

#[expect(
    clippy::print_stdout,
    reason = "spike harness: the measured numbers are the test's output"
)]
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
        println!(
            "spike1 region {name}: mean |Δ| = {mean:.3}, max |Δ| = {max} (decode {} ms)",
            region.elapsed.as_millis()
        );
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
#[ignore = "needs generated fixtures: scripts/gen_spike1.sh"]
fn ycbcr_444_matches_libjpeg_golden() {
    // Same JPEG bitstream, two conformant decoders: tiny rounding skew
    // only.
    let comparison = compare_variant("ycbcr444").expect("scripts/gen_spike1.sh has run");
    assert_close(&comparison, 0.51, 2);
}

#[test]
#[ignore = "needs generated fixtures: scripts/gen_spike1.sh"]
fn ycbcr_420_subsampled_matches_libjpeg_golden() {
    // Chroma upsampling filters legitimately differ between decoders
    // (fancy vs linear); the tolerance covers filter skew, not decode
    // bugs — a wrong-stride or wrong-plane bug produces errors two
    // orders of magnitude larger.
    let comparison = compare_variant("ycbcr420").expect("scripts/gen_spike1.sh has run");
    assert_close(&comparison, 0.8, 16);
}

#[test]
#[ignore = "needs generated fixtures: scripts/gen_spike1.sh"]
#[expect(
    clippy::print_stdout,
    reason = "spike harness: the measured numbers are the test's output"
)]
fn full_level_decode_perf_sanity() {
    // Perf floor, not a benchmark: decoding the full 2048×1536 level-0
    // (48 JPEG tiles) must be comfortably interactive.
    let mut tiff = open_variant("ycbcr420").expect("scripts/gen_spike1.sh has run");
    let started = Instant::now();
    let raster = tiff
        .decode_region(0, 0, 0, 2048, 1536)
        .expect("the level decodes");
    let elapsed = started.elapsed();
    println!(
        "spike1 full-level decode 2048×1536: {} ms",
        elapsed.as_millis()
    );
    assert_eq!((raster.width(), raster.height()), (2048, 1536));
    assert!(
        elapsed < Duration::from_secs(5),
        "pathologically slow decode: {elapsed:?}"
    );
}
