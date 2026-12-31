// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Property tests that end in pixels: requests drawn at random, served from
//! a sound master of each kind.

#[path = "support/awkward.rs"]
pub mod awkward;
#[path = "support/pixels.rs"]
pub mod pixels;
#[path = "support/png_image.rs"]
pub mod png_image;
#[path = "support/requests.rs"]
pub mod requests;
#[path = "support/serving.rs"]
pub mod serving;
#[path = "support/stated_size.rs"]
pub mod stated_size;
#[path = "support/tiled_tiff.rs"]
pub mod tiled_tiff;

use core::{error::Error, num::NonZero};
use std::io;

use iiif_core::{
    codec::{DEFAULT_MAX_DECODE_PIXELS, Master, MasterKind, open_master},
    colour::Engine,
    encode::JpegQuality,
    eval::{EvalError, evaluate},
    grammar::{ImageRequest, Region, Rotation, Size, SizeKind},
    info::Limits,
    pipeline::execute,
};
use proptest::{
    prelude::*,
    sample::{Index, select},
};

use crate::{
    awkward::{AwkwardMaster, awkward_masters, master_of},
    pixels::Pixels,
    requests::{format_strategy, quality_strategy, request_strategy},
    serving::{fixture, serve, serve_from},
    stated_size::stated_size,
};

/// A master of each kind that keeps every sample, and a pyramid one pixel
/// high.
const LOSSLESS: [&str; 32] = [
    "rgb_pyramid.tif",
    "tiff_p3.tif",
    "tiff_cmyk.tif",
    "layout_lzw.tif",
    "layout_packbits.tif",
    "layout_planar.tif",
    "layout_bigtiff_be.tif",
    "layout_gray16.tif",
    "layout_strips.tif",
    "layout_fax.tif",
    "layout_bits_white.tif",
    "layout_gray_alpha.tif",
    "layout_rgb_alpha.tif",
    "layout_rgb_multiplied.tif",
    "layout_webp.tif",
    "layout_cmyk_alpha.tif",
    "thin_gdal_pyramid.tif",
    "rgb_plain.png",
    "layout_palette.png",
    "layout_gray_alpha.png",
    "rgb_plain.webp",
    "rgb_plain.bmp",
    "rgb_plain.ppm",
    "rgb_plain.jxl",
    "lossless_rgb.jpg",
    "rgb_exact.jp2",
    "rgb_pyramid.jp2",
    "jp2_palette.jp2",
    "jp2_rgb16.jp2",
    "j2k_lossless.j2c",
    "htj2k_lossless.jhc",
    "htj2k_lossless.jph",
];

/// A master of each kind that keeps an approximation.
const LOSSY: [&str; 11] = [
    "rgb_plain.jpg",
    "rgb_progressive.jpg",
    "rgb_arithmetic.jpg",
    "rgb_arithmetic_progressive.jpg",
    "jpeg_tiff_ycbcr420.tif",
    "layout_jpeg_gray_alpha.tif",
    "layout_jpeg_gray_multiplied.tif",
    "layout_jpeg_rgb_alpha.tif",
    "layout_jpeg_rgb_multiplied.tif",
    "jp2_subsampled.jp2",
    "rgb_plain.gif",
];

/// The side of the largest output these tests ask for, in pixels: their own
/// choice, to keep each case small.
const LARGEST: u32 = 400;

/// A sound master, committed or built.
#[derive(Debug, Clone)]
enum Sound {
    Fixture(&'static str),
    Built(AwkwardMaster),
}

impl Sound {
    /// What it is, for a message.
    fn name(&self) -> &str {
        match self {
            Self::Fixture(name) => name,
            Self::Built(master) => &master.name,
        }
    }

    /// Open it.
    ///
    /// # Errors
    ///
    /// The file does not open as a master.
    fn opened(&self) -> Result<Box<dyn Master>, Box<dyn Error>> {
        Ok(match self {
            Self::Fixture(name) => open_master(
                fixture(name)?,
                DEFAULT_MAX_DECODE_PIXELS,
                &Engine::default(),
            )?,
            Self::Built(master) => open_master(
                io::Cursor::new(master.file.clone()),
                DEFAULT_MAX_DECODE_PIXELS,
                &Engine::default(),
            )?,
        })
    }

    /// The response body to the image request `path`.
    ///
    /// # Errors
    ///
    /// The request is refused, or the image does not decode or encode.
    fn answer(&self, path: &str) -> Result<Vec<u8>, Box<dyn Error>> {
        match self {
            Self::Fixture(name) => serve(name, path),
            Self::Built(_) => serve_from(self.opened()?.as_mut(), path),
        }
    }
}

/// The committed masters of these names, and the built ones, the lossless
/// alone where only they are asked for.
///
/// # Errors
///
/// A master cannot be built.
fn sound_masters(
    names: &[&'static str],
    only_lossless: bool,
) -> Result<[Vec<Sound>; 2], Box<dyn Error>> {
    let of_shapes: Vec<_> = awkward_masters().map(master_of).collect::<Result<_, _>>()?;
    let built = of_shapes
        .into_iter()
        .filter(|master| master.samples.is_some() || !only_lossless)
        .map(Sound::Built);
    let committed = names.iter().map(|name| Sound::Fixture(name));
    Ok([committed.collect(), built.collect()])
}

/// A committed master as often as a built one, though there are more of
/// those.
///
/// # Errors
///
/// As [`sound_masters`].
fn any_sound_master() -> Result<impl Strategy<Value = Sound>, Box<dyn Error>> {
    let [committed, built] = sound_masters(&[&LOSSLESS[..], &LOSSY].concat(), false)?;
    Ok(prop_oneof![select(committed), select(built)])
}

#[test]
fn every_kind_of_master_is_among_the_committed() {
    let kinds: Vec<_> = LOSSLESS
        .iter()
        .chain(&LOSSY)
        .map(|&name| {
            Sound::Fixture(name)
                .opened()
                .expect("a sound master opens")
                .kind()
        })
        .collect();
    let missing: Vec<_> = MasterKind::VARIANTS
        .iter()
        .filter(|kind| !kinds.contains(kind))
        .map(ToString::to_string)
        .collect();
    assert_eq!(missing, Vec::<String>::new());
}

/// A region asked at its own size is the same pixels cut from the whole.
#[test]
fn a_region_is_the_same_pixels_cut_from_the_whole() {
    let sources = sound_masters(&LOSSLESS, true).expect("the masters are built");
    let [committed, built] = sources.map(|masters| {
        let of_master = |master: Sound| {
            let answer = master
                .answer("full/max/0/default.png")
                .expect("a sound master is served");
            (
                master,
                Pixels::of_png(&answer).expect("the answer is a PNG"),
            )
        };
        masters.into_iter().map(of_master).collect::<Vec<_>>()
    });
    proptest!(|(
        from_built in any::<bool>(),
        which in any::<Index>(),
        corner in any::<(Index, Index)>(),
        far_corner in any::<(Index, Index)>(),
    )| {
        let (master, whole) = which.get(if from_built { &built } else { &committed });
        let name = master.name();
        let (left, top) = (corner.0.index(whole.width), corner.1.index(whole.height));
        let width = far_corner.0.index(whole.width.saturating_sub(left)).saturating_add(1);
        let height = far_corner.1.index(whole.height.saturating_sub(top)).saturating_add(1);
        let path = format!("{left},{top},{width},{height}/max/0/default.png");
        let answer = master.answer(&path).expect("a region inside the image is served");
        let region = Pixels::of_png(&answer).expect("the answer is a PNG");
        prop_assert_eq!((region.width, region.height), (width, height), "{}/{}", name, path);
        // Not `prop_assert_eq!`, which would print every sample of both.
        prop_assert!(
            region.samples == whole.cut((left, top), (width, height)),
            "{name}/{path}"
        );
    });
}

proptest! {
    /// The size asked for is the size served, its sides exchanged by a
    /// quarter turn.
    #[test]
    fn the_size_asked_for_is_the_size_served(
        master in any_sound_master().expect("the masters are built"),
        region in select(vec![Region::Full, Region::Square]),
        (width, height) in (1..=LARGEST, 1..=LARGEST),
        (mirror, turns) in (any::<bool>(), 0_u8..4),
        quality in quality_strategy(),
        format in format_strategy(),
    ) {
        let request = ImageRequest::new(
            region,
            Size::new(true, SizeKind::WidthHeight(width, height)),
            Rotation::new(mirror, f64::from(turns) * 90.0_f64),
            quality,
            format,
        );
        let answer = master.answer(&request.to_string()).expect("a sound master is served");
        let served = stated_size(format, &answer).expect("the answer states its size");
        let expected = if turns % 2 == 0 { (width, height) } else { (height, width) };
        prop_assert_eq!(served, expected, "{}/{}", master.name(), request);
    }

    /// A request the grammar accepts is refused by name or served.
    #[test]
    fn a_request_is_refused_by_name_or_served(
        master in any_sound_master().expect("the masters are built"),
        request in request_strategy(1024),
        jpeg_quality in (1_u8..=100).prop_filter_map("the encoder has it", JpegQuality::new),
    ) {
        let name = master.name();
        let mut opened = master.opened().expect("a sound master opens");
        let (width, height) = opened.dimensions();
        let side = NonZero::new(LARGEST).expect("the largest side is not zero");
        let limits = Limits::new(side, side, NonZero::<u64>::MAX);
        match evaluate(&request, width, height, opened.layout(), limits) {
            Ok(plan) => {
                let answer = execute(opened.as_mut(), &plan, jpeg_quality);
                prop_assert!(answer.is_ok(), "{name}/{request}: {:?}", answer.err());
            }
            Err(reason) => prop_assert!(
                matches!(
                    reason,
                    EvalError::RegionOutOfBounds
                        | EvalError::UpscaleWithoutFlag
                        | EvalError::BelowOnePixel
                        | EvalError::ExceedsLimits
                ),
                "{name}/{request}: {reason:?}"
            ),
        }
    }
}
