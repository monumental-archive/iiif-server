// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The codec seam across source formats: the same deterministic pattern
//! served from pyramidal TIFF, lossless JP2, plain JPEG, plain PNG, GIF, WebP,
//! BMP, PNM and JPEG XL — all through `open_master` and the shared pipeline.

#[path = "support/golden.rs"]
pub mod golden;
#[path = "support/pattern.rs"]
pub mod pattern;
#[path = "support/png_image.rs"]
pub mod png_image;
#[path = "support/serving.rs"]
pub mod serving;
#[path = "support/tiled_tiff.rs"]
pub mod tiled_tiff;

use core::{error::Error, num::NonZeroU32};
use std::{
    fs,
    io::{self, Read as _},
    path::Path,
};

use iiif_core::{
    codec::{CodecError, DEFAULT_MAX_DECODE_PIXELS, Master, TiffPyramid, open_master, open_page},
    colour::Engine,
    eval::evaluate,
    grammar::ImageRequest,
    image::Layout,
};
use iiif_harness::vote::components_apart;
use tiff::{
    TiffResult,
    encoder::{
        TiffEncoder,
        compression::{CompressionAlgorithm as _, Deflate, Lzw},
    },
    tags::{
        CompressionMethod, PhotometricInterpretation, PlanarConfiguration, Predictor, SampleFormat,
        Tag,
    },
};

use crate::{
    golden::{difference, read_ppm},
    pattern::{assert_every_pixel, expected_pixel, pixel_at},
    png_image::decode_png,
    serving::{fixture, limits, serve, serve_from},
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
    let master = open_master(
        fixture(name)?,
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )?
    .dimensions();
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
fn decoded(
    (width, height): (NonZeroU32, NonZeroU32),
    png: Vec<u8>,
) -> Result<Crop, Box<dyn Error>> {
    let (info, samples) = decode_png(io::Cursor::new(png))?;
    Ok(Crop {
        master: (width.get(), height.get()),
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
    let description = open_master(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .expect("the master opens")
        .describe();
    assert_eq!(description.width.get(), 1024);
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
fn a_gray_jpeg_is_decoded_to_one_channel() {
    let (header, golden) = read_ppm("gray_libjpeg.pgm").expect("the golden is a PGM");
    assert_eq!(header, ["P5", "203", "149", "255"]);
    for name in [
        "gray_plain.jpg",
        "gray_progressive.jpg",
        "gray_arithmetic.jpg",
        "gray_arithmetic_progressive.jpg",
    ] {
        let file = fixture(name).expect("the fixture is committed");
        let mut master = open_master(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
            .expect("the master opens");
        assert_eq!(master.layout(), Layout::Gray8, "{name}");
        let (width, height) = master.dimensions();
        let request = ImageRequest::parse("full/max/0/default.png").expect("a valid request");
        let within = limits().expect("no limit is zero");
        let whole = evaluate(&request, width, height, master.layout(), within)
            .expect("the image is within them");
        let raster = master
            .decode_crop(whole.crop, (whole.out_w, whole.out_h))
            .expect("the master decodes");
        assert_eq!((raster.width(), raster.height()), (203, 149), "{name}");
        assert_eq!(raster.layout(), Layout::Gray8, "{name}");
        let (_, largest) = difference(raster.data(), &golden).expect("there are samples");
        assert_eq!(largest, 0, "{name} differs from libjpeg");
    }
}

/// Neither libjpeg-turbo nor libvips reads one: the pictures are those the
/// files were written from, by the reference software of ISO/IEC 10918.
#[test]
fn a_lossless_arithmetic_jpeg_decodes_to_its_source() {
    for (name, source, size) in [
        (
            "gray_lossless_arithmetic.jpg",
            "layout_flat_twin.png",
            (384, 384),
        ),
        (
            "rgb_lossless_arithmetic.jpg",
            "jp2_openjpeg_subsampled.ppm",
            (128, 96),
        ),
    ] {
        let served =
            crop_via_pipeline(name, "full/max/0/default.png").expect("the master is served");
        let expected =
            crop_via_pipeline(source, "full/max/0/default.png").expect("the source is served");
        assert_eq!(served.size, size, "{name}");
        assert!(
            served.samples == expected.samples,
            "{name} differs from {source}"
        );
    }
}

/// Every fixture that is a JPEG is asked about. Of those named here none is a
/// master that is served whole.
#[test]
fn the_stored_components_are_what_the_reference_decodes() {
    let fixtures = iiif_harness::repository("tests/fixtures");
    let mut unread = Vec::new();
    let mut judged = 0_u32;
    let mut names: Vec<_> = fs::read_dir(&fixtures)
        .expect("the fixtures are there")
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| {
            Path::new(name)
                .extension()
                .is_some_and(|kind| kind == "jpg")
        })
        .collect();
    names.sort_unstable();
    for name in names {
        if serve(&name, "full/max/0/default.png").is_err() {
            unread.push(name);
            continue;
        }
        let jpeg = fs::read(fixtures.join(&name)).expect("the fixture is committed");
        assert_eq!(
            components_apart(&iiif_harness::output, &jpeg),
            Ok(None),
            "{name}"
        );
        judged = judged.saturating_add(1);
    }
    assert_eq!(
        unread,
        [
            "cut_lossless_gray.jpg",
            "gray_12_bit.jpg",
            "gray_hierarchical.jpg",
            "layout_lossless_planes.jpg",
            "lossless_unmarked.jpg",
        ]
    );
    assert!(judged > 0, "there are JPEG masters");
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
    let description = open_master(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .expect("the master opens")
        .describe();
    assert!(description.tiles.is_empty(), "no fake tiling advertised");
    assert_eq!(description.sizes.len(), 1);
}

#[test]
fn declared_dimension_bomb_is_rejected_before_allocating() {
    // Regression: found by fuzzing (fuzz/fuzz_targets/master_open.rs).
    // A 90-byte PNG header claiming 512×16777335 drove a 25 GB
    // allocation before any pixel arrived; the whole-decode ceiling now
    // rejects it at the header, with conversion advice.
    let file = fixture("bomb_declared_512x16777335.png").expect("the fixture is committed");
    let message = open_master(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .err()
        .expect("dimension bomb must be rejected")
        .to_string();
    assert!(message.contains("ceiling"), "got: {message}");
    assert!(message.contains("pyramidal"), "advice missing: {message}");
}

#[test]
fn a_tile_shorter_than_its_layout_is_refused() {
    // Half of an RGB tile, and a third of a planar one's blue.
    let colour = |planes, tiles| TiledImage {
        color: PhotometricInterpretation::RGB,
        samples: 3,
        planes,
        compression: CompressionMethod::PackBits,
        tiles,
        ..TiledImage::gray((16, 16), |_, _| 0)
    };
    // PackBits: 129 and a byte are 128 of that byte.
    let packed = |runs| [129, 7].repeat(runs);
    for image in [
        colour(PlanarConfiguration::Chunky, vec![packed(3)]),
        colour(
            PlanarConfiguration::Planar,
            vec![packed(2), packed(2), packed(1)],
        ),
    ] {
        let mut master = open_tiff(&[image]).expect("the master opens");
        let refusal = serve_from(master.as_mut(), "full/max/0/default.png")
            .expect_err("a short tile must be refused");
        assert_eq!(
            refusal.to_string(),
            "corrupt master: failed to fill whole buffer"
        );
    }
}

#[test]
fn each_supported_layout_serves_the_pixels_of_its_8_bit_twin() {
    for (name, twin, region) in [
        ("layout_palette.png", "rgb_plain.png", "0,0,16,16"),
        ("layout_rgb16.png", "rgb_plain.png", "full"),
        ("layout_gray_alpha.png", "layout_flat_twin.png", "full"),
        ("layout_gray16.tif", "layout_gray_twin.png", "full"),
        ("layout_rgb16.tif", "rgb_plain.png", "full"),
        ("layout_planar.tif", "rgb_plain.png", "full"),
        ("layout_bigtiff_le.tif", "rgb_plain.png", "full"),
        ("layout_bigtiff_be.tif", "rgb_plain.png", "full"),
        ("layout_packbits.tif", "rgb_plain.png", "0,0,64,48"),
        ("rgb_plain.webp", "rgb_plain.png", "full"),
        ("rgb_plain.bmp", "rgb_plain.png", "full"),
        ("rgb_plain.ppm", "rgb_plain.png", "full"),
        ("rgb_plain.jxl", "rgb_plain.png", "full"),
        ("layout_strips.tif", "rgb_plain.png", "full"),
        ("layout_fax.tif", "layout_bits_twin.png", "full"),
        ("layout_bits_white.tif", "layout_bits_twin.png", "full"),
        ("layout_gray_alpha.tif", "layout_flat_twin.png", "full"),
        ("layout_webp.tif", "rgb_plain.png", "full"),
    ] {
        let served =
            crop_via_pipeline(name, "full/max/0/default.png").expect("the master is served");
        let expected = crop_via_pipeline(twin, &format!("{region}/max/0/default.png"))
            .expect("the twin is served");
        assert_eq!(served.size, expected.size, "{name}");
        assert!(
            served.samples == expected.samples,
            "{name} differs from {twin}"
        );
    }
}

#[test]
fn an_lzw_tile_the_edge_cuts_is_read() {
    let file = fixture("layout_lzw.tif").expect("the fixture is committed");
    let mut master = TiffPyramid::open(file, &Engine::default()).expect("the master opens");
    let levels = [(512_u32, 384_u32), (256, 192), (128, 96)];
    let tiles = levels
        .iter()
        .enumerate()
        .flat_map(|(ifd, &(width, height))| {
            (0..height).step_by(144).flat_map(move |top| {
                (0..width).step_by(144).map(move |left| {
                    let across = width.saturating_sub(left).min(144);
                    let down = height.saturating_sub(top).min(144);
                    (ifd, left, top, across, down)
                })
            })
        });
    let refused: Vec<_> = tiles
        .filter_map(|(ifd, left, top, across, down)| {
            let err = master
                .decode_region(
                    ifd,
                    left,
                    top,
                    NonZeroU32::new(across).expect("not zero"),
                    NonZeroU32::new(down).expect("not zero"),
                )
                .err()?;
            Some((ifd, left, top, err.to_string()))
        })
        .collect();
    assert_eq!(refused, []);

    let served = crop_via_pipeline("layout_lzw.tif", "full/max/0/default.png")
        .expect("the master is served");
    let twin = crop_via_pipeline("layout_lzw_twin.png", "full/max/0/default.png")
        .expect("the twin is served");
    assert_eq!(served.size, twin.size);
    assert!(
        served.samples == twin.samples,
        "the master differs from its twin"
    );
}

#[test]
fn a_palette_jp2_serves_its_colours_from_one_level() {
    let file = fixture("jp2_palette.jp2").expect("the fixture is committed");
    let description = open_master(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .expect("the master opens")
        .describe();
    let sizes: Vec<_> = description
        .sizes
        .iter()
        .map(|size| (size.width, size.height))
        .collect();
    assert_eq!(sizes, [(128, 96)]);
    for path in ["full/max", "full/64,", "30,20,50,40/max"] {
        let request = format!("{path}/0/default.png");
        let served = crop_via_pipeline("jp2_palette.jp2", &request).expect("the master is served");
        let expected =
            crop_via_pipeline("jp2_palette_twin.png", &request).expect("the twin is served");
        assert_eq!(served.size, expected.size, "{path}");
        assert!(
            served.samples == expected.samples,
            "{path} differs from the twin"
        );
    }
}

/// What a refusal ends with that names every step to take.
const CONVERT: &str = "convert with: ";
/// What a refusal says first when the file does not say all of them.
const MADE_PLAIN: &str = "make it 8-bit gray or sRGB first, then convert with: ";
/// What it says first when vips does not read how the tiles are laid out.
const STORED_PLAINLY: &str = "store it with its planes together, in 256 px tiles, first, then \
    convert with: ";
/// The command alone, on a TIFF.
const TILE_IT: &str =
    "vips tiffsave \"in.tif[fail_on=warning]\" out.tif --tile --pyramid --compression deflate";

/// The same on a TIFF in ZSTD, which not every build of libvips for Windows
/// reads.
const TILE_ZSTD: &str = if cfg!(windows) {
    "vips tiffsave \"in.tif[fail_on=warning]\" out.tif --tile --pyramid --compression deflate \
    \u{2014} this command needs libvips' `all` build"
} else {
    TILE_IT
};

/// What a gray TIFF is told to run to lose its second sample.
const TO_ONE: &str = if cfg!(windows) {
    "vips extract_band \"in.tif[fail_on=warning]\" extract_band.v 0 --n 1, then: \
    vips tiffsave extract_band.v out.tif --tile --pyramid --compression deflate"
} else {
    "vips extract_band \"in.tif[fail_on=warning]\" extract_band.v 0 --n 1 && \
    vips tiffsave extract_band.v out.tif --tile --pyramid --compression deflate"
};

/// An image whose layout the matrix does not hold, what its refusal says of
/// it, and what that says to run: words, then commands.
type Refused = (TiledImage, &'static str, &'static str, &'static str);

/// One of each layout outside the matrix.
fn layouts_outside_the_matrix() -> [Refused; 8] {
    let gray = || TiledImage::gray((16, 16), |_, _| 0);
    let colour = |color, samples| TiledImage {
        color,
        samples,
        ..gray()
    };
    [
        (
            TiledImage { bits: 2, ..gray() },
            "is BlackIsZero, 1\u{d7}2-bit (Uint, Chunky)",
            CONVERT,
            TILE_IT,
        ),
        (
            TiledImage {
                samples: 2,
                extra: Some(0),
                ..gray()
            },
            "is BlackIsZero, 2\u{d7}8-bit (Uint, Chunky)",
            CONVERT,
            TO_ONE,
        ),
        (
            colour(PhotometricInterpretation::CIELab, 3),
            "is CIELab, 3\u{d7}8-bit (Uint, Chunky)",
            MADE_PLAIN,
            TILE_IT,
        ),
        (
            TiledImage { bits: 32, ..gray() },
            "is BlackIsZero, 1\u{d7}32-bit (Uint, Chunky)",
            MADE_PLAIN,
            TILE_IT,
        ),
        (
            TiledImage {
                format: SampleFormat::Int,
                ..gray()
            },
            "is BlackIsZero, 1\u{d7}8-bit (Int, Chunky)",
            MADE_PLAIN,
            TILE_IT,
        ),
        (
            TiledImage {
                bits: 32,
                format: SampleFormat::IEEEFP,
                ..colour(PhotometricInterpretation::RGB, 3)
            },
            "is RGB, 3\u{d7}32-bit (IEEEFP, Chunky)",
            MADE_PLAIN,
            TILE_IT,
        ),
        (
            TiledImage {
                bits: 16,
                ..colour(PhotometricInterpretation::YCbCr, 3)
            },
            "is YCbCr, 3\u{d7}16-bit (Uint, Chunky)",
            MADE_PLAIN,
            TILE_IT,
        ),
        (
            TiledImage {
                planes: PlanarConfiguration::Planar,
                tiles: vec![Vec::new(); 3],
                ..colour(PhotometricInterpretation::YCbCr, 3)
            },
            "is YCbCr, 3\u{d7}8-bit (Uint, Planar)",
            MADE_PLAIN,
            TILE_IT,
        ),
    ]
}

/// An RGB image whose every pixel is 10, 20, 30 and a fourth sample, 40, of
/// which the file says nothing.
fn four_samples() -> TiledImage {
    TiledImage {
        color: PhotometricInterpretation::RGB,
        samples: 4,
        extra: Some(0),
        tiles: vec![[10, 20, 30, 40].repeat(256)],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }
}

/// The whole of a TIFF of one `image`, as it is served.
///
/// # Errors
///
/// The TIFF is refused, or the request is not served.
fn whole_of(image: TiledImage) -> Result<Crop, Box<dyn Error>> {
    crop_of(open_tiff(&[image])?.as_mut(), "full/max/0/default.png")
}

#[test]
fn an_extra_sample_of_no_meaning_is_dropped() {
    let whole = whole_of(four_samples()).expect("the master is served");
    assert_eq!(whole.size, (16, 16));
    assert_eq!(whole.samples, [10, 20, 30].repeat(256));
}

#[test]
fn a_plane_of_no_meaning_is_dropped_though_a_predictor_is_used() {
    // Each tile is one sample to a pixel, which the fault of the predictor
    // does not reach. A row is its first sample, then no differences.
    let plane = |value| {
        let mut stream = Vec::new();
        Deflate::default()
            .write_to(&mut stream, &[vec![value], vec![0; 15]].concat().repeat(16))
            .map(|_| stream)
            .expect("the plane compresses")
    };
    let whole = whole_of(TiledImage {
        planes: PlanarConfiguration::Planar,
        compression: CompressionMethod::Deflate,
        predictor: Predictor::Horizontal,
        tiles: [10, 20, 30, 40].map(plane).to_vec(),
        ..four_samples()
    })
    .expect("the master is served");
    assert_eq!(whole.size, (16, 16));
    assert_eq!(whole.samples, [10, 20, 30].repeat(256));
}

/// The refusal `file` is met with when it is opened.
///
/// # Errors
///
/// It opens: its dimensions.
fn refusal(file: Vec<u8>) -> Result<CodecError, (NonZeroU32, NonZeroU32)> {
    match open_master(
        io::Cursor::new(file),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    ) {
        Ok(master) => Err(master.dimensions()),
        Err(err) => Ok(err),
    }
}

/// The fixture `name` with the header's bytes `sides`, which declare its width
/// and its height, replaced by `edited`.
///
/// # Errors
///
/// The fixture cannot be read, or does not hold `sides`.
fn redeclared(name: &str, sides: &[u8], edited: &[u8]) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut file = Vec::new();
    fixture(name)?.read_to_end(&mut file)?;
    let start = file
        .windows(sides.len())
        .position(|run| run == sides)
        .ok_or("the header is not there")?;
    file.splice(
        start..start.saturating_add(sides.len()),
        edited.iter().copied(),
    );
    Ok(file)
}

/// The bytes of a header with one of its sides made zero, and the words the
/// file is then refused with.
type Emptied = (&'static [u8], &'static str);

#[test]
fn a_master_that_declares_no_pixels_does_not_open() {
    const BAD_CODESTREAM: &str =
        "corrupt master: JP2 parse: native JPEG 2000 backend failed: invalid image dimensions";
    const BAD_BOX: &str =
        "corrupt master: JP2 parse: native JPEG 2000 backend failed: invalid JP2 box";
    // A fixture, the bytes of its header that hold its sides, and the same
    // with a width and then with a height of zero, each with its refusal.
    let rows: [(&str, &[u8], [Emptied; 2]); 5] = [
        (
            // The tags ImageWidth and ImageLength of the first image.
            "rgb_pyramid.tif",
            b"\0\x01\x03\0\x01\0\0\0\0\x04\0\0\x01\x01\x03\0\x01\0\0\0\0\x03",
            [
                (
                    b"\0\x01\x03\0\x01\0\0\0\0\0\0\0\x01\x01\x03\0\x01\0\0\0\0\x03",
                    "corrupt master: format error: invalid dimensions: 0x768",
                ),
                (
                    b"\0\x01\x03\0\x01\0\0\0\0\x04\0\0\x01\x01\x03\0\x01\0\0\0\0\0",
                    "corrupt master: format error: invalid dimensions: 1024x0",
                ),
            ],
        ),
        (
            // The header chunk, with its checksum.
            "rgb_plain.png",
            b"IHDR\0\0\x02\0\0\0\x01\x80\x08\x02\0\0\0\x54\x42\x4D\xE8",
            [
                (
                    b"IHDR\0\0\0\0\0\0\x01\x80\x08\x02\0\0\0\x0C\x2E\xF4\x29",
                    "corrupt master: PNG decode: Invalid image dimensions",
                ),
                (
                    b"IHDR\0\0\x02\0\0\0\0\0\x08\x02\0\0\0\xEC\x85\x52\x84",
                    "corrupt master: PNG decode: Invalid image dimensions",
                ),
            ],
        ),
        (
            // The frame header, which states the height first.
            "rgb_plain.jpg",
            b"\xFF\xC0\0\x11\x08\x03\0\x04\0",
            [
                (
                    b"\xFF\xC0\0\x11\x08\x03\0\0\0",
                    "corrupt master: JPEG headers: Image width or height is set to zero, cannot \
                    continue",
                ),
                (
                    b"\xFF\xC0\0\x11\x08\0\0\x04\0",
                    "unsupported master: a JPEG whose height is not in its header but after its \
                    image data (DNL) \u{2014} export it again from its source",
                ),
            ],
        ),
        (
            // The size segment of the codestream.
            "rgb_pyramid.jp2",
            b"\xFF\x51\0\x2F\0\0\0\0\x04\0\0\0\x03\0",
            [
                (b"\xFF\x51\0\x2F\0\0\0\0\0\0\0\0\x03\0", BAD_CODESTREAM),
                (b"\xFF\x51\0\x2F\0\0\0\0\x04\0\0\0\0\0", BAD_CODESTREAM),
            ],
        ),
        (
            // The file's header box, which states the height first.
            "rgb_pyramid.jp2",
            b"ihdr\0\0\x03\0\0\0\x04\0",
            [
                (b"ihdr\0\0\x03\0\0\0\0\0", BAD_BOX),
                (b"ihdr\0\0\0\0\0\0\x04\0", BAD_BOX),
            ],
        ),
    ];
    for (name, sides, edits) in rows {
        for (edited, words) in edits {
            let file = redeclared(name, sides, edited).expect("the header is rewritten");
            assert_eq!(
                refusal(file).map(|err| err.to_string()),
                Ok(words.to_owned()),
                "{name}"
            );
        }
    }
}

#[test]
fn a_layout_outside_the_matrix_is_refused_when_opened() {
    for (image, ..) in layouts_outside_the_matrix() {
        let file = tiled_tiff(&[image]).expect("the TIFF encodes");
        let err = refusal(file).expect("the master is refused");
        assert!(
            matches!(err, CodecError::Unsupported { what: _, remedy: _ }),
            "{err}"
        );
    }
}

/// The width of a tile the tests below declare: 32,768 pixels, the widest
/// vips writes.
const WIDEST: u16 = 0x8000;

/// A gray image a pixel wide and `rows` high, in one tile whose every row
/// is 65,536 bytes: 4,096 of them are what the decoder allows a tile.
fn wide_tile(rows: u16) -> TiledImage {
    TiledImage {
        size: (1, rows),
        tile: (WIDEST, 8192),
        bits: 16,
        tiles: vec![Vec::new()],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }
}

/// An RGB image a pixel wide and high, in one tile to each colour, whose
/// every row is 32,768 bytes and which is `rows` high.
fn wide_planes(rows: u16) -> TiledImage {
    TiledImage {
        size: (1, 1),
        tile: (WIDEST, rows),
        color: PhotometricInterpretation::RGB,
        samples: 3,
        planes: PlanarConfiguration::Planar,
        tiles: vec![vec![0; WIDEST.into()], Vec::new(), Vec::new()],
        ..TiledImage::gray((16, 16), |_, _| 0)
    }
}

/// What a TIFF is told to run to lose a fourth sample.
const TO_THREE: &str = if cfg!(windows) {
    "vips extract_band \"in.tif[fail_on=warning]\" extract_band.v 0 --n 3, then: \
    vips tiffsave extract_band.v out.tif --tile --pyramid --compression deflate"
} else {
    "vips extract_band \"in.tif[fail_on=warning]\" extract_band.v 0 --n 3 && \
    vips tiffsave extract_band.v out.tif --tile --pyramid --compression deflate"
};

#[test]
fn a_layout_the_decoder_cannot_be_relied_on_is_refused_when_opened() {
    let base = || TiledImage::gray((48, 8194), |_, _| 0);
    for (images, what, words, commands) in [
        (
            vec![TiledImage {
                compression: CompressionMethod::Deflate,
                predictor: Predictor::Horizontal,
                ..four_samples()
            }],
            "IFD 0 has 4 samples to a pixel of RGB, stored with a predictor, which is not read",
            CONVERT,
            TO_THREE,
        ),
        (
            vec![TiledImage {
                compression: CompressionMethod::LZW,
                ..four_samples()
            }],
            "IFD 0 has 4 samples to a pixel of RGB, compressed with LZW, which is not read",
            CONVERT,
            TO_THREE,
        ),
        (
            vec![wide_tile(4097)],
            "IFD 0 has tiles of 32768\u{d7}8192 pixels, 268500992 bytes to decode, past the \
            limit of 268435456",
            STORED_PLAINLY,
            TILE_IT,
        ),
        // The decoder clips the image's edge in the first plane alone.
        (
            vec![wide_planes(8208)],
            "IFD 0 has tiles of 32768\u{d7}8208 pixels, 268959744 bytes to decode, past the \
            limit of 268435456",
            STORED_PLAINLY,
            TILE_IT,
        ),
        // Every level counts.
        (
            vec![
                base(),
                TiledImage {
                    kind: Some(1),
                    size: (24, 4097),
                    ..wide_tile(4097)
                },
            ],
            "IFD 1 has tiles of 32768\u{d7}8192 pixels, 268500992 bytes to decode, past the \
            limit of 268435456",
            CONVERT,
            TILE_IT,
        ),
    ] {
        let file = tiled_tiff(&images).expect("the TIFF encodes");
        assert_eq!(
            refusal(file).map(|err| err.to_string()),
            Ok(format!(
                "unsupported master: {what} \u{2014} {words}{commands}"
            ))
        );
    }
}

#[test]
fn a_tile_at_the_decoders_limit_is_not_past_it_when_it_is_read() {
    // The tiles hold no samples, or a row of them: the decoder gets as far
    // as looking for the rest.
    for image in [wide_tile(4096), wide_planes(8192)] {
        let err = whole_of(image).err().expect("the tile is cut short");
        assert_eq!(
            err.to_string(),
            "corrupt master: failed to fill whole buffer"
        );
    }
}

#[test]
fn an_lzw_plane_of_no_meaning_is_dropped() {
    let compressed = |value| {
        let mut stream = Vec::new();
        Lzw.write_to(&mut stream, &[value; 256])
            .map(|_| stream)
            .expect("the plane compresses")
    };
    let whole = whole_of(TiledImage {
        planes: PlanarConfiguration::Planar,
        compression: CompressionMethod::LZW,
        tiles: [10, 20, 30, 40].map(compressed).to_vec(),
        ..four_samples()
    })
    .expect("the master is served");
    assert_eq!(whole.samples, [10, 20, 30].repeat(256));
}

#[test]
fn a_level_outside_the_matrix_is_refused_when_opened() {
    // The command converts the first image, which is the one vips reads.
    let images = [
        TiledImage::gray((48, 48), |_, _| 10),
        TiledImage {
            color: PhotometricInterpretation::CIELab,
            samples: 3,
            ..TiledImage::reduced((24, 24), 0)
        },
    ];
    let file = tiled_tiff(&images).expect("the TIFF encodes");
    assert_eq!(
        refusal(file).map(|err| err.to_string()),
        Ok(format!(
            "unsupported master: IFD 1 is CIELab, 3\u{d7}8-bit (Uint, Chunky), where gray of \
            1, 8 and 16 bits, and RGB and CMYK of 8 and 16 bits, are served \u{2014} \
            {CONVERT}{TILE_IT}"
        ))
    );
}

/// A TIFF that says it holds a 16×16 image, and not where.
///
/// # Errors
///
/// The TIFF does not encode.
fn bare_tiff(compression: CompressionMethod) -> TiffResult<Vec<u8>> {
    let mut file = io::Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut file)?;
    let mut directory = encoder.image_directory()?;
    for (tag, value) in [
        (Tag::ImageWidth, 16),
        (Tag::ImageLength, 16),
        (Tag::BitsPerSample, 8),
        (Tag::Compression, compression.to_u16()),
        (
            Tag::PhotometricInterpretation,
            PhotometricInterpretation::BlackIsZero.to_u16(),
        ),
    ] {
        directory.write_tag(tag, value)?;
    }
    directory.finish()?;
    Ok(file.into_inner())
}

#[test]
fn every_refusal_names_the_conversion() {
    const ANY: &str =
        "vips tiffsave \"in[fail_on=warning]\" out.tif --tile --pyramid --compression deflate";
    let compressed = |compression| {
        tiled_tiff(&[TiledImage {
            compression,
            ..TiledImage::gray((16, 16), |_, _| 0)
        }])
        .expect("the TIFF encodes")
    };
    let mut refused = vec![
        (
            b"not an image at all".to_vec(),
            "unrecognized master format (supported: TIFF, JP2, JPH, JPEG 2000 codestream, HTJ2K \
             codestream, JPEG, PNG, GIF, WebP, BMP, PNM, JPEG XL)"
                .to_owned(),
            MADE_PLAIN,
            ANY,
        ),
        (
            compressed(CompressionMethod::JPEG),
            "IFD 0 is compressed with JPEG, which is not read".to_owned(),
            MADE_PLAIN,
            TILE_IT,
        ),
        (
            compressed(CompressionMethod::ZSTD),
            "IFD 0 is compressed with ZSTD, which is not read".to_owned(),
            CONVERT,
            TILE_ZSTD,
        ),
        // Old-style JPEG may be in tags of its own.
        (
            bare_tiff(CompressionMethod::JPEG).expect("the TIFF encodes"),
            "a TIFF whose image is not in strips alone or in tiles alone".to_owned(),
            MADE_PLAIN,
            TILE_IT,
        ),
    ];
    refused.extend(
        layouts_outside_the_matrix().map(|(image, layout, words, commands)| {
            (
                tiled_tiff(&[image]).expect("the TIFF encodes"),
                format!(
                    "IFD 0 {layout}, where gray of 1, 8 and 16 bits, and RGB and CMYK of 8 and \
                    16 bits, are served"
                ),
                words,
                commands,
            )
        }),
    );
    for (file, what, words, commands) in refused {
        assert_eq!(
            refusal(file).map(|err| err.to_string()),
            Ok(format!(
                "unsupported master: {what} \u{2014} {words}{commands}"
            ))
        );
    }
}

/// Open the TIFF file of `images`.
///
/// # Errors
///
/// The TIFF does not encode, or is refused as a master.
fn open_tiff(images: &[TiledImage]) -> Result<Box<dyn Master>, Box<dyn Error>> {
    Ok(open_master(
        io::Cursor::new(tiled_tiff(images)?),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )?)
}

/// What a TIFF is told whose second image is marked as a level and is none.
const NOT_A_LEVEL: &str = "unsupported master: IFD 1 is marked as a reduced version of the image \
    before it, and is not one; a page holds one image and its reductions, and a copy holds the \
    page's first image alone \u{2014} convert with: vips tiffsave \"in.tif[fail_on=warning]\" out.tif --tile --pyramid --compression deflate";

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
fn a_second_image_that_is_not_marked_reduced_is_another_page() {
    // No mark, a mark that says nothing, a page of several, and a mask.
    for kind in [None, Some(0), Some(2), Some(4)] {
        let pages = [
            TiledImage::gray((48, 48), |_, _| 10),
            TiledImage {
                kind,
                ..TiledImage::gray((24, 24), |_, _| 200)
            },
        ];
        let first = open_tiff(&pages).expect("the first page opens").describe();
        // The second would be a level of the first by its size.
        assert_eq!(first.sizes.len(), 1, "{kind:?}");
        let file = tiled_tiff(&pages).expect("the TIFF encodes");
        let second = NonZeroU32::new(2).expect("not zero");
        let (width, height) = open_page(io::Cursor::new(file), second, &Engine::default())
            .expect("the second page opens")
            .dimensions();
        assert_eq!((width.get(), height.get()), (24, 24), "{kind:?}");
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

/// What a TIFF is told whose second image is marked as a level of the first,
/// and is another kind of picture.
const ANOTHER_KIND: &str = "unsupported master: IFD 1 is marked as a reduced version of the image \
    before it, and is another kind of picture; the images of a page are all gray, all RGB or all \
    CMYK, and a copy holds the page's first image alone \u{2014} convert with: ";

/// `image` in RGB, the three samples of a pixel each its gray one.
fn in_colour(image: TiledImage) -> TiledImage {
    let tiles = image.tiles.into_iter().map(|tile| {
        let pixels: Vec<_> = tile.into_iter().map(|gray| [gray; 3]).collect();
        pixels.into_flattened()
    });
    TiledImage {
        color: PhotometricInterpretation::RGB,
        samples: 3,
        tiles: tiles.collect(),
        ..image
    }
}

#[test]
fn a_level_of_another_kind_is_refused() {
    let base = || TiledImage::gray((64, 64), |_, _| 10);
    let level = || TiledImage::reduced((32, 32), 200);
    for images in [[base(), in_colour(level())], [in_colour(base()), level()]] {
        assert_eq!(
            open_tiff(&images)
                .map(|master| master.dimensions())
                .map_err(|err| err.to_string()),
            Err(format!("{ANOTHER_KIND}{TILE_IT}")),
            "{:?}, then {:?}",
            images[0].color,
            images[1].color
        );
    }
}

#[test]
fn a_level_may_be_stored_in_another_way_than_its_base() {
    let images = [
        in_colour(TiledImage::gray((64, 64), |_, _| 10)),
        // 16-bit samples, each colour in tiles of its own.
        TiledImage {
            color: PhotometricInterpretation::RGB,
            samples: 3,
            bits: 16,
            planes: PlanarConfiguration::Planar,
            tiles: [50, 60, 70]
                .into_iter()
                .flat_map(|value| vec![vec![value; 512]; 4])
                .collect(),
            ..TiledImage::reduced((32, 32), 0)
        },
        // Luma, and chroma that is none.
        TiledImage {
            color: PhotometricInterpretation::YCbCr,
            samples: 3,
            tiles: vec![[200, 128, 128].repeat(256)],
            ..TiledImage::reduced((16, 16), 0)
        },
    ];
    let mut master = open_tiff(&images).expect("the master opens");
    for (side, pixel) in [(64, [10; 3]), (32, [50, 60, 70]), (16, [200; 3])] {
        let level = crop_of(master.as_mut(), &format!("full/{side},/0/default.png"))
            .expect("the level is served");
        assert_eq!(level.size, (side, side));
        let (pixels, _) = level.samples.as_chunks();
        assert!(pixels.iter().all(|got| *got == pixel), "{side}");
    }
}

#[test]
fn a_pyramid_of_a_one_pixel_side_is_served() {
    // libvips' decode of the three levels, side by side.
    let golden = crop_via_pipeline("thin_gdal_pyramid_levels.png", "full/max/0/default.png")
        .expect("the golden is served");
    assert_eq!(golden.size, (5250, 1));
    let (levels, _) = golden.samples.as_chunks::<3>();

    let file = fixture("thin_gdal_pyramid.tif").expect("the fixture is committed");
    let mut master = TiffPyramid::open(file, &Engine::default()).expect("the master opens");
    let sizes: Vec<_> = master
        .describe()
        .sizes
        .iter()
        .map(|size| (size.width, size.height))
        .collect();
    assert_eq!(sizes, [(750, 1), (1500, 1), (3000, 1)]);
    // Column 200 of each, among the levels side by side.
    for (ifd, first) in [(0, 200), (1, 3200), (2, 4700)] {
        // Across the edge between two tiles.
        let region = master
            .decode_region(
                ifd,
                200,
                0,
                NonZeroU32::new(400).expect("not zero"),
                NonZeroU32::MIN,
            )
            .expect("the region decodes");
        let (pixels, _) = region.data().as_chunks::<3>();
        let expected: Vec<_> = levels.iter().skip(first).take(400).collect();
        assert!(pixels.iter().eq(expected), "level {ifd}");
    }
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
