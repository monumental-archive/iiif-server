// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! End-to-end pixel path against the committed deterministic fixture:
//! open a pyramidal TIFF, derive info.json from its real structure,
//! decode a region, resize, transform, encode — and verify actual pixel
//! values (the fixture pattern encodes each pixel's coordinates).

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

#[path = "support/pattern.rs"]
pub mod pattern;
#[path = "support/png_image.rs"]
pub mod png_image;
#[path = "support/serving.rs"]
pub mod serving;

use core::error::Error;
use std::{fs::File, io};

use iiif_core::{
    codec::{Master as _, TiffPyramid},
    eval::evaluate,
    grammar::ImageRequest,
    image::Layout,
    info::Info,
};
use png::ColorType;
use serde_json::Value;
use zune_jpeg::JpegDecoder;

use crate::{
    pattern::{assert_every_pixel, expected_pixel, pixel_at},
    png_image::decode_png,
    serving::{LIMITS, fixture, serve},
};

const MASTER: &str = "rgb_pyramid.tif";

/// # Errors
///
/// The fixture is missing, or is not a pyramid.
fn pyramid() -> Result<TiffPyramid<File>, Box<dyn Error>> {
    Ok(TiffPyramid::open(fixture(MASTER)?)?)
}

#[test]
fn pyramid_structure_is_surveyed() {
    let tiff = pyramid().expect("the pyramid opens");
    assert_eq!(tiff.dimensions(), (1024, 768));
    let scale_factors: Vec<_> = tiff
        .levels()
        .iter()
        .map(|level| level.scale_factor)
        .collect();
    assert_eq!(
        scale_factors,
        [1, 2, 4],
        "vips halves 1024\u{2192}512\u{2192}256"
    );
    let tile = tiff
        .levels()
        .first()
        .map(|level| (level.tile_width, level.tile_height));
    assert_eq!(tile, Some((256, 256)));
}

#[test]
fn info_json_derives_from_actual_pyramid() {
    let tiff = pyramid().expect("the pyramid opens");
    let description = tiff.describe();
    let info = Info::new(
        "https://example.org/iiif/3/rgb_pyramid.tif".to_owned(),
        &description,
        LIMITS,
    );
    let document: Value = serde_json::from_str(&info.to_json()).expect("info.json is JSON");
    // Sizes ascend, one per level; tiles are the real pyramid's 256px
    // tiles at 1/2/4.
    let expected: Value = serde_json::from_str(
        r#"{
            "@context": "http://iiif.io/api/image/3/context.json",
            "id": "https://example.org/iiif/3/rgb_pyramid.tif",
            "type": "ImageService3",
            "protocol": "http://iiif.io/api/image",
            "profile": "level2",
            "width": 1024,
            "height": 768,
            "maxWidth": 8192,
            "maxHeight": 8192,
            "maxArea": 67108864,
            "sizes": [
                {"width": 256, "height": 192},
                {"width": 512, "height": 384},
                {"width": 1024, "height": 768}
            ],
            "tiles": [{"width": 256, "scaleFactors": [1, 2, 4]}],
            "extraQualities": ["color", "gray", "bitonal"],
            "extraFormats": ["gif", "jp2", "pdf", "tif", "webp"],
            "extraFeatures": [
                "mirroring",
                "regionSquare",
                "rotationArbitrary",
                "sizeByConfinedWh",
                "sizeByDistortedWh",
                "sizeByWh",
                "sizeUpscaling"
            ]
        }"#,
    )
    .expect("the expected document is JSON");
    assert_eq!(document, expected);
}

#[test]
fn full_region_decode_matches_pattern() {
    let mut tiff = pyramid().expect("the pyramid opens");
    let raster = tiff
        .decode_region(0, 0, 0, 1024, 768)
        .expect("the region decodes");
    assert_eq!((raster.width(), raster.height()), (1024, 768));
    assert_eq!(raster.layout(), Layout::Rgb8, "fixture is RGB");
    assert_every_pixel(raster.data(), (1024, 768), (0, 0));
}

#[test]
fn sub_tile_region_decode_is_exact() {
    let mut tiff = pyramid().expect("the pyramid opens");
    // A region straddling four tiles: (200..520, 200..460).
    let raster = tiff
        .decode_region(0, 200, 200, 320, 260)
        .expect("the region decodes");
    assert_eq!((raster.width(), raster.height()), (320, 260));
    assert_eq!(raster.layout(), Layout::Rgb8, "fixture is RGB");
    assert_every_pixel(raster.data(), (320, 260), (200, 200));
}

#[test]
fn one_real_tile_decoded_resized_encoded() {
    // The M0 acceptance demo: a native 256px tile, downscaled, as JPEG
    // and PNG.
    let path = "256,256,256,256/128,/0/default.png";
    let request = ImageRequest::parse(path).expect("the request parses");
    let plan = evaluate(&request, 1024, 768, LIMITS).expect("the request evaluates");
    assert_eq!((plan.out_w, plan.out_h), (128, 128));

    let png = serve(MASTER, path).expect("the tile is served");
    let (info, samples) = decode_png(io::Cursor::new(&png)).expect("the answer is a PNG");
    assert_eq!((info.width, info.height), (128, 128));
    assert_eq!(info.color_type, ColorType::Rgb);

    // The pattern is linear in x (r channel) and y (g channel), so
    // Lanczos downscale-by-2 must land close to the source midpoint
    // value. Check the raster's own coordinate mapping: output (ox, oy)
    // ↔ source (256 + 2·ox, 256 + 2·oy).
    for ((x, y), (source_x, source_y)) in [
        ((32, 32), (320, 320)),
        ((64, 64), (384, 384)),
        ((100, 20), (456, 296)),
    ] {
        let got: [u8; 3] = pixel_at(&samples, 128, x, y).expect("inside the image");
        let expected = expected_pixel(source_x, source_y);
        for (channel, (sample, wanted)) in got.iter().zip(expected).take(2).enumerate() {
            assert!(
                sample.abs_diff(wanted) <= 3,
                "channel {channel} at ({x},{y}): got {got:?}, expected ≈{expected:?}"
            );
        }
    }

    // Same request as JPEG: decodes and has the right dimensions.
    let jpeg = serve(MASTER, "256,256,256,256/128,/0/default.jpg").expect("the tile is served");
    assert!(jpeg.starts_with(&[0xFF, 0xD8]), "JPEG SOI marker");
    let mut decoder = JpegDecoder::new(io::Cursor::new(&jpeg));
    let pixels = decoder.decode().expect("the answer is a JPEG");
    assert_eq!(decoder.dimensions(), Some((128, 128)));
    assert_eq!(pixels.len(), 128 * 128 * 3);
}

#[test]
fn quality_and_rotation_transforms() {
    // Gray quality produces single-channel PNG.
    let gray = serve(MASTER, "0,0,256,256/64,/0/gray.png").expect("gray is served");
    let (gray_info, _) = decode_png(io::Cursor::new(&gray)).expect("the answer is a PNG");
    assert_eq!(gray_info.color_type, ColorType::Grayscale);

    // Bitonal: only 0 and 255 survive.
    let bitonal = serve(MASTER, "0,0,256,256/64,/0/bitonal.png").expect("bitonal is served");
    let (_, samples) = decode_png(io::Cursor::new(&bitonal)).expect("the answer is a PNG");
    assert!(samples.iter().all(|sample| matches!(sample, 0 | 255)));

    // 90° rotation swaps dimensions.
    let turned =
        serve(MASTER, "0,0,512,256/256,128/90/default.png").expect("the rotation is served");
    let (turned_info, _) = decode_png(io::Cursor::new(&turned)).expect("the answer is a PNG");
    assert_eq!((turned_info.width, turned_info.height), (128, 256));
}

#[test]
fn level_selection_uses_pyramid() {
    let tiff = pyramid().expect("the pyramid opens");
    // Full image at 256 wide → downscale factor 4 → deepest level.
    assert_eq!(tiff.level_for_scale(4.0).scale_factor, 4);
    // Factor 3 → level 2 (enough detail), not level 4.
    assert_eq!(tiff.level_for_scale(3.0).scale_factor, 2);
    assert_eq!(tiff.level_for_scale(1.0).scale_factor, 1);
    // Upscales still read level 1.
    assert_eq!(tiff.level_for_scale(0.5).scale_factor, 1);
}

#[test]
fn mirroring_reverses_rows() {
    let bytes =
        serve(MASTER, "0,0,256,256/256,/!0/default.png").expect("the mirror image is served");
    let (_, samples) = decode_png(io::Cursor::new(&bytes)).expect("the answer is a PNG");
    // Mirrored: output x → source x' = 255 - x, so r channel runs 255→0.
    assert_eq!(
        pixel_at(&samples, 256, 0, 0),
        Some(expected_pixel(255, 0)),
        "left edge after mirror"
    );
    assert_eq!(
        pixel_at(&samples, 256, 255, 0),
        Some(expected_pixel(0, 0)),
        "right edge after mirror"
    );
}
