// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! SPIKE 2 (M0): `j2k` correctness and region-at-scale performance against
//! `OpenJPEG` goldens, on a large tiled pyramidal JP2.
//!
//! Requires generated fixtures: `scripts/gen_spike2.sh`.
//! Ignored by default so `cargo test` stays hermetic.
//!
//! Also answers the two open sub-questions from the design spec:
//! decomposition-level metadata exposure (yes: `Info::resolution_levels`
//! and `Info::tile_layout`) and rayon pinning (`CpuDecodeParallelism`).

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

#[path = "support/golden.rs"]
pub mod golden;

use core::{error::Error, time::Duration};
use std::{fs, io, time::Instant};

use j2k::{
    CpuDecodeParallelism, Downscale, J2kDecoder, J2kEncodeValidation, J2kScratchPool,
    J2kToHtj2kOptions, PixelFormat, Rect, recode_j2k_to_htj2k_lossless,
};

use crate::golden::{difference, generated, read_ppm};

/// # Errors
///
/// The generated master is missing.
fn fixture_bytes(variant: &str) -> io::Result<Vec<u8>> {
    fs::read(generated(&format!("spike2_{variant}.jp2")))
}

/// Decode the 512×512 region at `x`, `y` as RGB, and time it.
///
/// # Errors
///
/// The bytes are not a codestream the decoder accepts.
fn decode_region(
    bytes: &[u8],
    (x, y): (u32, u32),
    parallelism: CpuDecodeParallelism,
) -> Result<(Vec<u8>, Duration), Box<dyn Error>> {
    let mut decoder = J2kDecoder::new(bytes)?;
    decoder.set_cpu_decode_parallelism(parallelism);
    let mut pool = J2kScratchPool::new();
    let mut samples = vec![0; 512 * 512 * 3];
    let region = Rect {
        x,
        y,
        w: 512,
        h: 512,
    };
    let started = Instant::now();
    decoder.decode_region_into(&mut pool, &mut samples, 512 * 3, PixelFormat::Rgb8, region)?;
    Ok((samples, started.elapsed()))
}

#[test]
#[ignore = "needs generated fixtures: scripts/gen_spike2.sh"]
#[expect(
    clippy::print_stdout,
    reason = "spike harness: the measured numbers are the test's output"
)]
fn metadata_exposes_pyramid_structure() {
    let bytes = fixture_bytes("lossless").expect("scripts/gen_spike2.sh has run");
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
    let (width, height) = info.dimensions;
    println!(
        "spike2 metadata: {width}×{height}, {} resolution levels, {}×{} tiles",
        info.resolution_levels, tiles.tile_width, tiles.tile_height
    );
}

#[test]
#[ignore = "needs generated fixtures: scripts/gen_spike2.sh"]
#[expect(
    clippy::print_stdout,
    reason = "spike harness: the measured numbers are the test's output"
)]
fn lossless_region_is_bit_exact_vs_openjpeg() {
    let bytes = fixture_bytes("lossless").expect("scripts/gen_spike2.sh has run");
    let (ours, elapsed) = decode_region(&bytes, (3072, 2560), CpuDecodeParallelism::Auto)
        .expect("the region decodes");
    let (header, golden) =
        read_ppm("spike2_golden_lossless_region.ppm").expect("scripts/gen_spike2.sh has run");
    assert_eq!(header, ["P6", "512", "512", "255"]);
    let (mean, max) = difference(&ours, &golden).expect("the region has samples");
    println!(
        "spike2 lossless region: mean |Δ| = {mean:.4}, max |Δ| = {max} ({} ms)",
        elapsed.as_millis()
    );
    assert_eq!(max, 0, "reversible 5/3 must be bit-exact across decoders");
}

#[test]
#[ignore = "needs generated fixtures: scripts/gen_spike2.sh"]
#[expect(
    clippy::print_stdout,
    reason = "spike harness: the measured numbers are the test's output"
)]
fn lossy_region_matches_openjpeg() {
    let bytes = fixture_bytes("lossy").expect("scripts/gen_spike2.sh has run");
    let (ours, elapsed) = decode_region(&bytes, (3072, 2560), CpuDecodeParallelism::Auto)
        .expect("the region decodes");
    let (header, golden) =
        read_ppm("spike2_golden_lossy_region.ppm").expect("scripts/gen_spike2.sh has run");
    assert_eq!(header, ["P6", "512", "512", "255"]);
    let (mean, max) = difference(&ours, &golden).expect("the region has samples");
    println!(
        "spike2 lossy region: mean |Δ| = {mean:.4}, max |Δ| = {max} ({} ms)",
        elapsed.as_millis()
    );
    // Irreversible 9/7 permits small cross-decoder float skew — never
    // structural error.
    assert!(mean <= 0.5_f64, "mean error {mean}");
    assert!(max <= 4, "max error {max}");
}

#[test]
#[ignore = "needs generated fixtures: scripts/gen_spike2.sh"]
#[expect(
    clippy::print_stdout,
    reason = "spike harness: the measured numbers are the test's output"
)]
fn region_at_scale_matches_reduced_resolution_golden() {
    // Reversible decode is exact at reduced resolution too; irreversible
    // permits the skew it permits at full resolution.
    for (variant, max_mean, max_peak) in [("lossless", 0.0_f64, 0), ("lossy", 0.5_f64, 4)] {
        let bytes = fixture_bytes(variant).expect("scripts/gen_spike2.sh has run");
        let mut decoder = J2kDecoder::new(&bytes).expect("the master parses");
        let mut pool = J2kScratchPool::new();
        let mut samples = vec![0; 2048 * 2048 * 3];
        let started = Instant::now();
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
        let elapsed = started.elapsed();
        let (header, golden) = read_ppm(&format!("spike2_golden_{variant}_r2.ppm"))
            .expect("scripts/gen_spike2.sh has run");
        assert_eq!(header, ["P6", "2048", "2048", "255"]);
        let (mean, max) = difference(&samples, &golden).expect("the image has samples");
        println!(
            "spike2 {variant} quarter-scale full-image: mean |Δ| = {mean:.4}, max |Δ| = {max} ({} ms)",
            elapsed.as_millis()
        );
        assert!(mean <= max_mean, "{variant}: mean error {mean}");
        assert!(max <= max_peak, "{variant}: max error {max}");
    }
}

#[test]
#[ignore = "needs generated fixtures: scripts/gen_spike2.sh"]
#[expect(
    clippy::print_stdout,
    reason = "spike harness: the measured numbers are the test's output"
)]
fn region_at_scale_perf_gate() {
    // The IIIF hot path: a tile-sized region from a huge image, at native
    // and reduced scale. Numbers are recorded in docs/spikes/; the hard
    // assertion here is only "interactive" (< 250 ms release / < 2.5 s
    // debug per op), and four times that on one thread.
    let (parallel_budget, serial_budget) = if cfg!(debug_assertions) {
        (Duration::from_millis(2500), Duration::from_secs(10))
    } else {
        (Duration::from_millis(250), Duration::from_secs(1))
    };
    let bytes = fixture_bytes("lossless").expect("scripts/gen_spike2.sh has run");
    let (_, parallel) = decode_region(&bytes, (3072, 2560), CpuDecodeParallelism::Auto)
        .expect("the region decodes in parallel");
    let (_, serial) = decode_region(&bytes, (3072, 2560), CpuDecodeParallelism::Serial)
        .expect("the region decodes on one thread");
    println!(
        "spike2 512×512 region decode: parallel {} ms, serial (pinned for worker-pool \
        integration) {} ms",
        parallel.as_millis(),
        serial.as_millis()
    );
    assert!(
        parallel < parallel_budget,
        "parallel too slow: {parallel:?}"
    );
    assert!(serial < serial_budget, "serial too slow: {serial:?}");
}

#[test]
#[ignore = "needs generated fixtures: scripts/gen_spike2.sh"]
#[expect(
    clippy::print_stdout,
    reason = "spike harness: the measured numbers are the test's output"
)]
fn htj2k_recode_then_decode_matches_golden() {
    // HTJ2K arrives free with j2k: recode a classic lossless master to
    // HT (lossless), decode the same region, compare to the same OpenJPEG
    // golden — three-way agreement classic/HT/opj. The 4096² master is
    // used because full-image recode of the 8192² one exceeds j2k's
    // 512 MiB host-allocation cap (finding recorded in docs/spikes/).
    let bytes = fixture_bytes("lossless4k").expect("scripts/gen_spike2.sh has run");
    // The built-in round-trip validation rejects images this large; this
    // test IS the external validation (it decodes the result and compares
    // to the OpenJPEG golden).
    let mut options = J2kToHtj2kOptions::default();
    options.validation = J2kEncodeValidation::External;
    let recoded =
        recode_j2k_to_htj2k_lossless(&bytes, options).expect("the master recodes to HTJ2K");
    let (ours, elapsed) = decode_region(&recoded.bytes, (1024, 1024), CpuDecodeParallelism::Auto)
        .expect("the HTJ2K region decodes");
    let (header, golden) =
        read_ppm("spike2_golden_lossless4k_region.ppm").expect("scripts/gen_spike2.sh has run");
    assert_eq!(header, ["P6", "512", "512", "255"]);
    let (mean, max) = difference(&ours, &golden).expect("the region has samples");
    println!(
        "spike2 HTJ2K region: mean |Δ| = {mean:.4}, max |Δ| = {max} ({} ms)",
        elapsed.as_millis()
    );
    assert_eq!(max, 0, "lossless HT recode must stay bit-exact");
}
