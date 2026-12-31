// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! End-to-end pixel path against the committed deterministic fixture:
//! open a pyramidal TIFF, derive info.json from its real structure,
//! decode a region, resize, transform, encode — and verify actual pixel
//! values (the fixture pattern encodes each pixel's coordinates).

#[path = "support/pattern.rs"]
pub mod pattern;
#[path = "support/png_image.rs"]
pub mod png_image;
#[path = "support/serving.rs"]
pub mod serving;
#[path = "support/tiled_tiff.rs"]
pub mod tiled_tiff;

use core::{error::Error, num::NonZeroU32};
use std::{fs::File, io};

use iiif_core::{
    codec::{Master as _, TiffPyramid},
    colour::Engine,
    eval::evaluate,
    grammar::ImageRequest,
    image::Layout,
    info::Info,
};
use num_traits::cast::ToPrimitive as _;
use png::ColorType;
use serde_json::Value;
use tiff::tags::PhotometricInterpretation;
use zune_jpeg::JpegDecoder;

use crate::{
    pattern::{assert_every_pixel, expected_pixel, pixel_at},
    png_image::decode_png,
    serving::{fixture, limits, serve, serve_from},
    tiled_tiff::{TiledImage, tiled_tiff},
};

const MASTER: &str = "rgb_pyramid.tif";

/// # Errors
///
/// The fixture is missing, or is not a pyramid.
fn pyramid() -> Result<TiffPyramid<File>, Box<dyn Error>> {
    Ok(TiffPyramid::open(fixture(MASTER)?, &Engine::default())?)
}

/// Open a pyramid of `images`, largest first.
///
/// # Errors
///
/// The TIFF does not encode, or is not a pyramid.
fn built_pyramid(
    images: &[TiledImage],
) -> Result<TiffPyramid<io::Cursor<Vec<u8>>>, Box<dyn Error>> {
    Ok(TiffPyramid::open(
        io::Cursor::new(tiled_tiff(images)?),
        &Engine::default(),
    )?)
}

#[test]
fn info_json_derives_from_actual_pyramid() {
    let tiff = pyramid().expect("the pyramid opens");
    let description = tiff.describe();
    let info = Info::new(
        "https://example.org/iiif/3/rgb_pyramid.tif".to_owned(),
        &description,
        limits().expect("no limit is zero"),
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
                "canonicalLinkHeader",
                "mirroring",
                "profileLinkHeader",
                "rotationArbitrary",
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
        .decode_region(
            0,
            0,
            0,
            NonZeroU32::new(1024).expect("not zero"),
            NonZeroU32::new(768).expect("not zero"),
        )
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
        .decode_region(
            0,
            200,
            200,
            NonZeroU32::new(320).expect("not zero"),
            NonZeroU32::new(260).expect("not zero"),
        )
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
    let (width, height) = pyramid().expect("the pyramid opens").dimensions();
    assert_eq!((width.get(), height.get()), (1024, 768));
    let plan = evaluate(
        &request,
        width,
        height,
        Layout::Rgb8,
        limits().expect("no limit is zero"),
    )
    .expect("the request evaluates");
    assert_eq!((plan.out_w.get(), plan.out_h.get()), (128, 128));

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

#[test]
fn a_request_reads_the_level_its_scale_needs() {
    // Each level is one gray of its own, so an answer names its level.
    let mut tiff = built_pyramid(&[
        TiledImage::gray((64, 64), |_, _| 10),
        TiledImage::reduced((32, 32), 20),
        TiledImage::reduced((16, 16), 30),
    ])
    .expect("the pyramid opens");
    // At 24 px the second level is resampled: the third is too small.
    for (size, gray) in [(64, 10), (32, 20), (24, 20), (16, 30), (8, 30)] {
        let png = serve_from(&mut tiff, &format!("full/{size},/0/default.png"))
            .expect("the image is served");
        let (info, samples) = decode_png(io::Cursor::new(&png)).expect("the answer is a PNG");
        assert_eq!((info.width, info.height), (size, size));
        assert_eq!(info.color_type, ColorType::Grayscale);
        assert!(
            samples.iter().all(|sample| *sample == gray),
            "{size} px wide: expected {gray} throughout, got {samples:?}"
        );
    }
}

#[test]
fn a_size_that_changes_one_side_is_resampled() {
    // The point a quarter along each side is source pixel (64, 64).
    for ((width, height), (x, y)) in [((256, 128), (64, 32)), ((128, 256), (32, 64))] {
        let path = format!("0,0,256,256/{width},{height}/0/default.png");
        let png = serve(MASTER, &path).expect("the image is served");
        let (info, samples) = decode_png(io::Cursor::new(&png)).expect("the answer is a PNG");
        assert_eq!(
            (info.width.to_usize(), info.height.to_usize()),
            (Some(width), Some(height))
        );
        let [red, green, _]: [u8; 3] = pixel_at(&samples, width, x, y).expect("inside the image");
        assert!(
            red.abs_diff(64) <= 3 && green.abs_diff(64) <= 3,
            "{width}\u{d7}{height}: got ({red}, {green}), expected \u{2248}(64, 64)"
        );
    }
}

#[test]
fn a_second_image_that_shrinks_one_side_only_is_not_a_level() {
    for second in [(16, 32), (32, 16)] {
        assert_eq!(
            built_pyramid(&[
                TiledImage::gray((32, 32), |_, _| 0),
                TiledImage::reduced(second, 0)
            ])
            .map(|tiff| tiff.dimensions())
            .map_err(|err| err.to_string()),
            Err(
                "unsupported master: IFD 1 is marked as a reduced version of the \
                image before it, and is not one; a page holds one image and its \
                reductions, and a copy holds the page's first image alone \u{2014} convert with: \
                vips tiffsave \"in.tif[fail_on=warning]\" out.tif --tile --pyramid --compression deflate"
                    .to_owned()
            ),
            "second image {second:?}"
        );
    }
}

#[test]
fn ycbcr_samples_become_rgb() {
    // ITU-T T.871 on (Y, Cb, Cr) = (100, 90, 200):
    //   R = 100 + 1.402 * 72                    = 200.944
    //   G = 100 + 0.344136 * 38 - 0.714136 * 72 =  61.659
    //   B = 100 - 1.772 * 38                    =  32.664
    let mut tiff = built_pyramid(&[TiledImage {
        color: PhotometricInterpretation::YCbCr,
        samples: 3,
        tiles: vec![[100, 90, 200].repeat(256)],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }])
    .expect("the pyramid opens");
    let raster = tiff
        .decode_region(
            0,
            0,
            0,
            NonZeroU32::new(16).expect("not zero"),
            NonZeroU32::new(16).expect("not zero"),
        )
        .expect("the region decodes");
    assert_eq!(raster.layout(), Layout::Rgb8);
    assert_eq!(raster.data(), [201, 62, 33].repeat(256));
}

#[test]
fn a_pyramid_states_its_oblong_tiles_and_warns_of_nothing() {
    let tiff = built_pyramid(&[TiledImage {
        tile: (16, 32),
        tiles: vec![vec![0; 512]],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }])
    .expect("the pyramid opens");
    let tiles: Vec<_> = tiff
        .describe()
        .tiles
        .iter()
        .map(|tiles| (tiles.width, tiles.height))
        .collect();
    assert_eq!(tiles, [(16, Some(32))]);
    assert_eq!(tiff.advisories(), []);
}
