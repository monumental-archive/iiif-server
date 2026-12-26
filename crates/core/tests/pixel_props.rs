// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Property tests that end in pixels: requests drawn at random, served from
//! a sound master of each kind.

#[path = "support/png_image.rs"]
pub mod png_image;
#[path = "support/requests.rs"]
pub mod requests;
#[path = "support/serving.rs"]
pub mod serving;
#[path = "support/stated_size.rs"]
pub mod stated_size;

use core::{error::Error, num::NonZero};
use std::io;

use iiif_core::{
    codec::open_master,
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
    png_image::decode_png,
    requests::{format_strategy, quality_strategy, request_strategy},
    serving::{fixture, serve},
    stated_size::stated_size,
};

/// A master of each kind that keeps every sample.
const LOSSLESS: [&str; 14] = [
    "rgb_pyramid.tif",
    "layout_lzw.tif",
    "layout_packbits.tif",
    "layout_planar.tif",
    "layout_bigtiff_be.tif",
    "layout_gray16.tif",
    "rgb_plain.png",
    "layout_palette.png",
    "layout_gray_alpha.png",
    "lossless_rgb.jpg",
    "rgb_exact.jp2",
    "rgb_pyramid.jp2",
    "jp2_palette.jp2",
    "jp2_rgb16.jp2",
];

/// A master of each kind that keeps an approximation.
const LOSSY: [&str; 4] = [
    "rgb_plain.jpg",
    "rgb_progressive.jpg",
    "jpeg_tiff_ycbcr420.tif",
    "jp2_subsampled.jp2",
];

/// The side of the largest output these tests ask for, in pixels: their own
/// choice, to keep each case small.
const LARGEST: u32 = 400;

/// The picture an answer holds.
struct Pixels {
    width: usize,
    height: usize,
    /// Bytes to a row.
    row: usize,
    /// Bytes to a pixel.
    pixel: usize,
    samples: Vec<u8>,
}

impl Pixels {
    /// The picture a PNG of 8-bit samples holds.
    ///
    /// # Errors
    ///
    /// The bytes are not a PNG, or its sides do not fit memory.
    fn of_png(answer: &[u8]) -> Result<Self, Box<dyn Error>> {
        let (info, samples) = decode_png(io::Cursor::new(answer))?;
        Ok(Self {
            width: info.width.try_into()?,
            height: info.height.try_into()?,
            row: info.line_size,
            pixel: info.color_type.samples(),
            samples,
        })
    }

    /// The samples of the part `width` × `height` whose corner is `left`,
    /// `top`.
    fn cut(&self, (left, top): (usize, usize), (width, height): (usize, usize)) -> Vec<u8> {
        self.samples
            .chunks(self.row)
            .skip(top)
            .take(height)
            .flat_map(|row| row.chunks(self.pixel).skip(left).take(width))
            .flatten()
            .copied()
            .collect()
    }
}

/// A region asked at its own size is the same pixels cut from the whole.
#[test]
fn a_region_is_the_same_pixels_cut_from_the_whole() {
    let wholes = LOSSLESS.map(|name| {
        let answer = serve(name, "full/max/0/default.png").expect("a sound master is served");
        (name, Pixels::of_png(&answer).expect("the answer is a PNG"))
    });
    proptest!(|(
        which in any::<Index>(),
        corner in any::<(Index, Index)>(),
        far_corner in any::<(Index, Index)>(),
    )| {
        let (name, whole) = which.get(&wholes);
        let (left, top) = (corner.0.index(whole.width), corner.1.index(whole.height));
        let width = far_corner.0.index(whole.width.saturating_sub(left)).saturating_add(1);
        let height = far_corner.1.index(whole.height.saturating_sub(top)).saturating_add(1);
        let path = format!("{left},{top},{width},{height}/max/0/default.png");
        let answer = serve(name, &path).expect("a region inside the image is served");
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
        name in select([&LOSSLESS[..], &LOSSY].concat()),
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
        let answer = serve(name, &request.to_string()).expect("a sound master is served");
        let served = stated_size(format, &answer).expect("the answer states its size");
        let expected = if turns % 2 == 0 { (width, height) } else { (height, width) };
        prop_assert_eq!(served, expected, "{}/{}", name, request);
    }

    /// A request the grammar accepts is refused by name or served.
    #[test]
    fn a_request_is_refused_by_name_or_served(
        name in select([&LOSSLESS[..], &LOSSY].concat()),
        request in request_strategy(1024),
    ) {
        let file = fixture(name).expect("the fixture opens");
        let mut master = open_master(file).expect("a sound master opens");
        let (width, height) = master.dimensions();
        let side = NonZero::new(LARGEST).expect("the largest side is not zero");
        let limits = Limits::new(side, side, NonZero::<u64>::MAX);
        match evaluate(&request, width, height, master.layout(), limits) {
            Ok(plan) => {
                let answer = execute(master.as_mut(), &plan);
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
