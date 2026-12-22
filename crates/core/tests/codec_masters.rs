// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The codec seam across source formats: the same deterministic pattern
//! served from pyramidal TIFF, lossless JP2, plain JPEG, and plain PNG —
//! all through `open_master` and the shared pipeline.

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
use std::io;

use iiif_core::{codec::open_master, eval::evaluate, grammar::ImageRequest, pipeline};
use tiff::{TiffResult, encoder::TiffEncoder, tags::Tag};

use crate::{
    pattern::{assert_every_pixel, expected_pixel, pixel_at},
    png_image::decode_png,
    serving::{LIMITS, fixture, serve},
};

/// A crop of a master, served as PNG and decoded.
struct Crop {
    /// The whole master's dimensions.
    master: (u32, u32),
    size: (u32, u32),
    samples: Vec<u8>,
}

/// Serve a crop of the fixture `name` as PNG through the full pipeline.
///
/// # Errors
///
/// The fixture does not open, the request is not served, or the answer is
/// not a PNG.
fn crop_via_pipeline(name: &str, path: &str) -> Result<Crop, Box<dyn Error>> {
    let master = open_master(fixture(name)?)?.dimensions();
    let (info, samples) = decode_png(io::Cursor::new(serve(name, path)?))?;
    Ok(Crop {
        master,
        size: (info.width, info.height),
        samples,
    })
}

#[test]
fn jp2_partial_grid_master_serves_exact_pixels() {
    // 512px tiles on 1024×768: the bottom row is partial. Region decode
    // on partial grids needs the fixed j2k (frames-sg/j2k#62); this
    // pins bit-exactness through the region path.
    let crop = crop_via_pipeline("rgb_pyramid.jp2", "300,200,256,256/max/0/default.png")
        .expect("the crop is served");
    assert_eq!(crop.master, (1024, 768), "master dimensions");
    assert_eq!(crop.size, (256, 256));
    // Lossless 5/3: exact.
    assert_every_pixel(&crop.samples, (256, 256), (300, 200));
}

#[test]
fn jp2_exact_grid_master_serves_exact_pixels() {
    // 256px tiles divide 1024×768 exactly.
    let crop = crop_via_pipeline("rgb_exact.jp2", "300,200,256,256/max/0/default.png")
        .expect("the crop is served");
    assert_eq!(crop.master, (1024, 768), "master dimensions");
    assert_eq!(crop.size, (256, 256));
    assert_every_pixel(&crop.samples, (256, 256), (300, 200));
}

#[test]
fn jp2_describe_exposes_resolution_ladder() {
    let file = fixture("rgb_pyramid.jp2").expect("the fixture is committed");
    let description = open_master(file).expect("the master opens").describe();
    assert_eq!(description.width, 1024);
    let tiles: Vec<_> = description
        .tiles
        .iter()
        .map(|tiles| (tiles.width, tiles.scale_factors.as_slice()))
        .collect();
    assert_eq!(tiles, [(512, [1, 2, 4, 8].as_slice())]);
    assert_eq!(description.sizes.len(), 4);
    assert_eq!(description.sizes.last().map(|size| size.width), Some(1024));
}

#[test]
fn jp2_downscaled_request_uses_reduced_resolution() {
    // Full image at 256 wide: the codec should decode at 1/4, and the
    // result must still match the pattern (averaged, so tolerance).
    let crop = crop_via_pipeline("rgb_pyramid.jp2", "full/256,/0/default.png")
        .expect("the crop is served");
    assert_eq!(crop.master, (1024, 768), "master dimensions");
    assert_eq!(crop.size, (256, 192));
    // Downsampled smooth ramps stay near the midpoint sample.
    let [got, ..]: [u8; 3] = pixel_at(&crop.samples, 256, 100, 100).expect("inside the image");
    let [expected, ..] = expected_pixel(400, 400);
    assert!(got.abs_diff(expected) <= 8);
}

#[test]
fn plain_jpeg_master_serves() {
    let crop = crop_via_pipeline("rgb_plain.jpg", "300,200,256,256/max/0/default.png")
        .expect("the crop is served");
    assert_eq!(crop.master, (1024, 768), "master dimensions");
    assert_eq!(crop.size, (256, 256));
    // Q92 JPEG of a smooth-ish ramp: small tolerance, structure intact.
    for ((x, y), (source_x, source_y)) in [
        ((0, 0), (300, 200)),
        ((13, 40), (313, 240)),
        ((100, 60), (400, 260)),
        ((255, 100), (555, 300)),
    ] {
        let got: [u8; 3] = pixel_at(&crop.samples, 256, x, y).expect("inside the image");
        let expected = expected_pixel(source_x, source_y);
        for (channel, (sample, wanted)) in got.iter().zip(expected).enumerate() {
            assert!(
                sample.abs_diff(wanted) <= 12,
                "pixel ({x},{y}) channel {channel}: got {got:?} expected {expected:?}"
            );
        }
    }
}

#[test]
fn plain_png_master_serves() {
    let crop = crop_via_pipeline("rgb_plain.png", "100,100,256,256/max/0/default.png")
        .expect("the crop is served");
    assert_eq!(crop.master, (512, 384), "master dimensions");
    assert_eq!(crop.size, (256, 256));
    assert_every_pixel(&crop.samples, (256, 256), (100, 100));
}

#[test]
fn simple_masters_describe_honestly() {
    let file = fixture("rgb_plain.png").expect("the fixture is committed");
    let description = open_master(file).expect("the master opens").describe();
    assert!(description.tiles.is_empty(), "no fake tiling advertised");
    assert_eq!(description.sizes.len(), 1);
}

#[test]
fn unrecognized_master_is_actionable() {
    let message = open_master(io::Cursor::new(b"not an image at all".to_vec()))
        .err()
        .expect("garbage must not open")
        .to_string();
    assert!(message.contains("supported"), "got: {message}");
}

#[test]
fn declared_dimension_bomb_is_rejected_before_allocating() {
    // Regression: found by fuzzing (fuzz/fuzz_targets/master_open.rs).
    // A 90-byte PNG header claiming 512×16777335 drove a 25 GB
    // allocation before any pixel arrived; the whole-decode ceiling now
    // rejects it at the header, with conversion advice.
    let file = fixture("bomb_declared_512x16777335.png").expect("the fixture is committed");
    let message = open_master(file)
        .err()
        .expect("dimension bomb must be rejected")
        .to_string();
    assert!(message.contains("ceiling"), "got: {message}");
    assert!(message.contains("pyramidal"), "advice missing: {message}");
}

/// A one-tile RGB TIFF, 16×16, with its samples stored as separate
/// planes: three tiles of one channel each.
///
/// # Errors
///
/// The encoder refuses a value it is given.
fn planar_rgb_tiff() -> TiffResult<Vec<u8>> {
    let mut file = io::Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut file)?;
    let mut directory = encoder.image_directory()?;
    let mut planes = Vec::new();
    for value in [10_u8, 20, 30] {
        let offset = directory.write_data(&[value; 256][..])?;
        planes.push(u32::try_from(offset)?);
    }
    for (tag, value) in [
        (Tag::ImageWidth, 16_u16),
        (Tag::ImageLength, 16),
        (Tag::Compression, 1),
        (Tag::PhotometricInterpretation, 2),
        (Tag::SamplesPerPixel, 3),
        (Tag::PlanarConfiguration, 2),
        (Tag::TileWidth, 16),
        (Tag::TileLength, 16),
    ] {
        directory.write_tag(tag, value)?;
    }
    directory.write_tag(Tag::BitsPerSample, &[8_u16; 3][..])?;
    directory.write_tag(Tag::TileOffsets, planes.as_slice())?;
    directory.write_tag(Tag::TileByteCounts, &[256_u32; 3][..])?;
    directory.finish()?;
    Ok(file.into_inner())
}

#[test]
fn a_tile_shorter_than_its_layout_is_refused() {
    // One plane is a third of the samples an RGB tile needs.
    let file = planar_rgb_tiff().expect("the TIFF encodes");
    let mut master = open_master(io::Cursor::new(file)).expect("the master opens");
    let request = ImageRequest::parse("full/max/0/default.png").expect("the request parses");
    let plan = evaluate(&request, 16, 16, LIMITS).expect("the request evaluates");
    let refusal =
        pipeline::execute(master.as_mut(), &plan).expect_err("a short tile must be refused");
    assert_eq!(refusal.to_string(), "corrupt master: short tile data");
}
