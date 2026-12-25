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
#[path = "support/tiled_tiff.rs"]
pub mod tiled_tiff;

use core::error::Error;
use std::io;

use iiif_core::codec::{Master, open_master};
use tiff::tags::{PhotometricInterpretation, PlanarConfiguration};

use crate::{
    pattern::{assert_every_pixel, expected_pixel, pixel_at},
    png_image::decode_png,
    serving::{fixture, serve, serve_from},
    tiled_tiff::{TiledImage, tiled_tiff},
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
    decoded(master, serve(name, path)?)
}

/// Serve a crop of an opened master as PNG.
///
/// # Errors
///
/// The request is not served, or the answer is not a PNG.
fn crop_of(master: &mut dyn Master, path: &str) -> Result<Crop, Box<dyn Error>> {
    decoded(master.dimensions(), serve_from(master, path)?)
}

/// The crop a PNG answer holds, of a master of these dimensions.
///
/// # Errors
///
/// The answer is not a PNG.
fn decoded(master: (u32, u32), png: Vec<u8>) -> Result<Crop, Box<dyn Error>> {
    let (info, samples) = decode_png(io::Cursor::new(png))?;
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

#[test]
fn a_tile_shorter_than_its_layout_is_refused() {
    // One plane is a third of the samples an RGB tile needs.
    let file = tiled_tiff(&[TiledImage {
        kind: None,
        size: (16, 16),
        tile: (16, 16),
        color: PhotometricInterpretation::RGB,
        samples: 3,
        planes: PlanarConfiguration::Planar,
        tiles: [10, 20, 30].map(|value| vec![value; 256]).to_vec(),
    }])
    .expect("the TIFF encodes");
    let mut master = open_master(io::Cursor::new(file)).expect("the master opens");
    let refusal = serve_from(master.as_mut(), "full/max/0/default.png")
        .expect_err("a short tile must be refused");
    assert_eq!(refusal.to_string(), "corrupt master: short tile data");
}

/// Open the TIFF file of `images`.
///
/// # Errors
///
/// The TIFF does not encode, or is refused as a master.
fn open_tiff(images: &[TiledImage]) -> Result<Box<dyn Master>, Box<dyn Error>> {
    Ok(open_master(io::Cursor::new(tiled_tiff(images)?))?)
}

/// What a TIFF is told whose second image is not a level.
const NOT_A_LEVEL: &str = "unsupported master: IFD 1 is not marked as a reduced version of the \
    image before it, or is not one; a pyramid holds one image and its reductions \u{2014} \
    convert the first image with: vips tiffsave in.tif out.tif --tile --pyramid";

#[test]
fn a_level_that_is_not_a_whole_fraction_serves_its_own_pixels() {
    let images = [
        TiledImage::gray((48, 48), |_, _| 10),
        TiledImage {
            kind: Some(1),
            ..TiledImage::gray((32, 32), |x, _| if x < 16 { 50 } else { 200 })
        },
    ];
    let mut master = open_tiff(&images).expect("the master opens");
    let half =
        crop_of(master.as_mut(), "24,0,24,48/12,/0/default.png").expect("the half is served");
    assert_eq!(half.size, (12, 24));
    assert_eq!(half.samples, [200; 12 * 24]);
}

#[test]
fn a_second_image_that_is_not_marked_reduced_is_no_level() {
    // No mark, a mark that says nothing, a page of several, and a mask.
    for kind in [None, Some(0), Some(2), Some(4)] {
        let pages = [
            TiledImage::gray((48, 48), |_, _| 10),
            TiledImage {
                kind,
                ..TiledImage::gray((32, 32), |_, _| 200)
            },
        ];
        assert_eq!(
            open_tiff(&pages)
                .map(|master| master.dimensions())
                .map_err(|err| err.to_string()),
            Err(NOT_A_LEVEL.to_owned()),
            "{kind:?}"
        );
    }
}

#[test]
fn a_marked_level_of_another_shape_is_refused() {
    let images = [
        TiledImage::gray((48, 48), |_, _| 10),
        TiledImage::reduced((32, 16), 200),
    ];
    assert_eq!(
        open_tiff(&images)
            .map(|master| master.dimensions())
            .map_err(|err| err.to_string()),
        Err(NOT_A_LEVEL.to_owned())
    );
}

#[test]
fn a_stretched_size_is_drawn_from_a_level_with_enough_rows() {
    let striped = |_, y: u16| if y.is_multiple_of(2) { 0 } else { 255 };
    let images = [
        TiledImage::gray((1024, 768), striped),
        TiledImage::reduced((512, 384), 128),
        TiledImage::reduced((256, 192), 128),
    ];
    let mut master = open_tiff(&images).expect("the master opens");
    let narrow = crop_of(master.as_mut(), "full/64,768/0/default.png").expect("the size is served");
    let rows: Vec<u8> = [[0; 64], [255; 64]].concat().repeat(384);
    assert_eq!(narrow.size, (64, 768));
    assert_eq!(narrow.samples, rows);
}

/// Masters whose base is all 10 and whose one level, half of it, is all
/// 200: the odd side rounded up, then down.
fn halved_masters() -> [[TiledImage; 2]; 2] {
    [((1025, 768), (513, 384)), ((1000, 667), (500, 333))].map(|(base, level)| {
        [
            TiledImage::gray(base, |_, _| 10),
            TiledImage::reduced(level, 200),
        ]
    })
}

#[test]
fn a_listed_size_and_an_edge_tile_are_the_levels_own_pixels() {
    let requests = [
        ["full/513,384", "1024,0,1,768/1,384"],
        ["full/500,333", "512,512,488,155/244,78"],
    ];
    for (images, paths) in halved_masters().iter().zip(requests) {
        let mut master = open_tiff(images).expect("the master opens");
        for path in paths {
            let answer = crop_of(master.as_mut(), &format!("{path}/0/default.png"))
                .expect("the image is served");
            assert!(answer.samples.iter().all(|sample| *sample == 200), "{path}");
        }
    }
}

#[test]
fn a_pixel_asked_at_its_own_size_is_the_bases() {
    for images in &halved_masters() {
        let mut master = open_tiff(images).expect("the master opens");
        let pixel =
            crop_of(master.as_mut(), "7,7,1,1/1,1/0/default.png").expect("the pixel is served");
        assert_eq!((pixel.size, pixel.samples), ((1, 1), vec![10]));
    }
}

/// The scale factors of the TIFF whose images have these sizes, the ones
/// after the first marked as reduced. Its tiles hold no samples: opening a
/// master reads none.
///
/// # Errors
///
/// The TIFF does not encode, or is refused as a master.
fn scale_factors(sizes: &[(u16, u16)]) -> Result<Vec<u32>, Box<dyn Error>> {
    let images: Vec<_> = sizes
        .iter()
        .zip(0_u32..)
        .map(|(&(width, height), number)| TiledImage {
            kind: Some(number.min(1)),
            size: (width, height),
            tile: (width.next_multiple_of(16), height.next_multiple_of(16)),
            tiles: vec![Vec::new()],
            ..TiledImage::gray((16, 16), |_, _| 0)
        })
        .collect();
    let described = open_tiff(&images)?.describe();
    Ok(described
        .tiles
        .into_iter()
        .flat_map(|tiles| tiles.scale_factors)
        .collect())
}

// The sizes below are those `vips tiffsave --tile --pyramid` of libvips
// 8.19.0 gives an image of the first.

#[test]
fn a_tall_pyramids_narrow_level_is_a_level() {
    let sizes = [
        (2000, 20000),
        (1000, 10000),
        (500, 5000),
        (250, 2500),
        (125, 1250),
        (62, 625),
    ];
    let factors = scale_factors(&sizes).expect("the pyramid opens");
    assert_eq!(factors, [1, 2, 4, 8, 16, 32]);
}

#[test]
fn a_small_levels_factor_is_the_ladders() {
    let sizes = [
        (1400, 4962),
        (700, 2481),
        (350, 1240),
        (175, 620),
        (87, 310),
        (43, 155),
    ];
    let factors = scale_factors(&sizes).expect("the pyramid opens");
    assert_eq!(factors, [1, 2, 4, 8, 16, 32]);
}
