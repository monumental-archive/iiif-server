// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Masters of one row, of one column and of few pixels, in every format: the
//! arithmetic of regions, sizes and tiles at an edge of one.

#[path = "support/awkward.rs"]
pub mod awkward;
#[path = "support/pixels.rs"]
pub mod pixels;
#[path = "support/png_image.rs"]
pub mod png_image;
#[path = "support/stated_size.rs"]
pub mod stated_size;
#[path = "support/tiled_tiff.rs"]
pub mod tiled_tiff;

use core::{
    error::Error,
    num::{NonZero, TryFromIntError},
};
use std::io;

use iiif_core::{
    codec::{CodecError, Master, open_master},
    eval::{EvalError, evaluate},
    grammar::ImageRequest,
    info::Limits,
    pipeline::execute,
};

use crate::{
    awkward::{AwkwardMaster, awkward_shapes, masters_of},
    pixels::Pixels,
    stated_size::stated_size,
};

/// The answer to a request: an image's width and height, or why there is
/// none.
type Answer = Result<(u32, u32), EvalError>;

/// A side that the scale leaves nothing of.
const SMALL: Answer = Err(EvalError::BelowOnePixel);
/// A size larger than the region, asked without the `^`.
const LARGER: Answer = Err(EvalError::UpscaleWithoutFlag);
/// A size past the limits below.
const PAST: Answer = Err(EvalError::ExceedsLimits);

/// What each master is asked: the whole, a width of 1, an upscale, two
/// rotations, a square, a width of 4, a height of 1, a hundredth, one pixel,
/// a JP2, a PDF and the largest upscale.
const REQUESTS: [&str; 13] = [
    "full/max/0/default.png",
    "full/1,/0/default.png",
    "full/^8,/0/default.png",
    "full/max/45/default.png",
    "full/max/90/default.png",
    "square/max/0/default.png",
    "full/4,/0/default.png",
    "full/,1/0/default.png",
    "full/pct:1/0/default.png",
    "0,0,1,1/max/0/default.png",
    "full/max/0/default.jp2",
    "full/max/0/default.pdf",
    "full/^max/0/default.png",
];

/// The answer to each of [`REQUESTS`] on each shape: worked out by the
/// specification's rules for a size, a side going to the nearest pixel, and
/// not read from what the server answers.
const ANSWERS: [((u16, u16), [Answer; 13]); 21] = [
    (
        (1, 1),
        [
            Ok((1, 1)),
            Ok((1, 1)),
            Ok((8, 8)),
            Ok((2, 2)),
            Ok((1, 1)),
            Ok((1, 1)),
            LARGER,
            Ok((1, 1)),
            SMALL,
            Ok((1, 1)),
            Ok((1, 1)),
            Ok((1, 1)),
            Ok((256, 256)),
        ],
    ),
    (
        (1, 2),
        [
            Ok((1, 2)),
            Ok((1, 2)),
            Ok((8, 16)),
            Ok((3, 3)),
            Ok((2, 1)),
            Ok((1, 1)),
            LARGER,
            Ok((1, 1)),
            SMALL,
            Ok((1, 1)),
            Ok((1, 2)),
            Ok((1, 2)),
            Ok((181, 362)),
        ],
    ),
    (
        (1, 3),
        [
            Ok((1, 3)),
            Ok((1, 3)),
            Ok((8, 24)),
            Ok((3, 3)),
            Ok((3, 1)),
            Ok((1, 1)),
            LARGER,
            SMALL,
            SMALL,
            Ok((1, 1)),
            Ok((1, 3)),
            Ok((1, 3)),
            Ok((147, 443)),
        ],
    ),
    (
        (1, 7),
        [
            Ok((1, 7)),
            Ok((1, 7)),
            Ok((8, 56)),
            Ok((6, 6)),
            Ok((7, 1)),
            Ok((1, 1)),
            LARGER,
            SMALL,
            SMALL,
            Ok((1, 1)),
            Ok((1, 7)),
            Ok((1, 7)),
            Ok((96, 677)),
        ],
    ),
    (
        (1, 3000),
        [
            Ok((1, 3000)),
            Ok((1, 3000)),
            PAST,
            Ok((2123, 2123)),
            Ok((3000, 1)),
            Ok((1, 1)),
            LARGER,
            SMALL,
            SMALL,
            Ok((1, 1)),
            Ok((1, 3000)),
            Ok((1, 3000)),
            Ok((1, 3000)),
        ],
    ),
    (
        (2, 1),
        [
            Ok((2, 1)),
            Ok((1, 1)),
            Ok((8, 4)),
            Ok((3, 3)),
            Ok((1, 2)),
            Ok((1, 1)),
            LARGER,
            Ok((2, 1)),
            SMALL,
            Ok((1, 1)),
            Ok((2, 1)),
            Ok((2, 1)),
            Ok((362, 181)),
        ],
    ),
    (
        (2, 2),
        [
            Ok((2, 2)),
            Ok((1, 1)),
            Ok((8, 8)),
            Ok((3, 3)),
            Ok((2, 2)),
            Ok((2, 2)),
            LARGER,
            Ok((1, 1)),
            SMALL,
            Ok((1, 1)),
            Ok((2, 2)),
            Ok((2, 2)),
            Ok((256, 256)),
        ],
    ),
    (
        (2, 3),
        [
            Ok((2, 3)),
            Ok((1, 2)),
            Ok((8, 12)),
            Ok((4, 4)),
            Ok((3, 2)),
            Ok((2, 2)),
            LARGER,
            Ok((1, 1)),
            SMALL,
            Ok((1, 1)),
            Ok((2, 3)),
            Ok((2, 3)),
            Ok((209, 313)),
        ],
    ),
    (
        (2, 7),
        [
            Ok((2, 7)),
            Ok((1, 4)),
            Ok((8, 28)),
            Ok((7, 7)),
            Ok((7, 2)),
            Ok((2, 2)),
            LARGER,
            SMALL,
            SMALL,
            Ok((1, 1)),
            Ok((2, 7)),
            Ok((2, 7)),
            Ok((136, 478)),
        ],
    ),
    (
        (2, 3000),
        [
            Ok((2, 3000)),
            Ok((1, 1500)),
            PAST,
            Ok((2123, 2123)),
            Ok((3000, 2)),
            Ok((2, 2)),
            LARGER,
            SMALL,
            SMALL,
            Ok((1, 1)),
            Ok((2, 3000)),
            Ok((2, 3000)),
            Ok((2, 3000)),
        ],
    ),
    (
        (3, 1),
        [
            Ok((3, 1)),
            SMALL,
            Ok((8, 3)),
            Ok((3, 3)),
            Ok((1, 3)),
            Ok((1, 1)),
            LARGER,
            Ok((3, 1)),
            SMALL,
            Ok((1, 1)),
            Ok((3, 1)),
            Ok((3, 1)),
            Ok((443, 147)),
        ],
    ),
    (
        (3, 2),
        [
            Ok((3, 2)),
            Ok((1, 1)),
            Ok((8, 5)),
            Ok((4, 4)),
            Ok((2, 3)),
            Ok((2, 2)),
            LARGER,
            Ok((2, 1)),
            SMALL,
            Ok((1, 1)),
            Ok((3, 2)),
            Ok((3, 2)),
            Ok((313, 209)),
        ],
    ),
    (
        (3, 3),
        [
            Ok((3, 3)),
            Ok((1, 1)),
            Ok((8, 8)),
            Ok((5, 5)),
            Ok((3, 3)),
            Ok((3, 3)),
            LARGER,
            Ok((1, 1)),
            SMALL,
            Ok((1, 1)),
            Ok((3, 3)),
            Ok((3, 3)),
            Ok((256, 256)),
        ],
    ),
    (
        (3, 7),
        [
            Ok((3, 7)),
            Ok((1, 2)),
            Ok((8, 19)),
            Ok((8, 8)),
            Ok((7, 3)),
            Ok((3, 3)),
            LARGER,
            SMALL,
            SMALL,
            Ok((1, 1)),
            Ok((3, 7)),
            Ok((3, 7)),
            Ok((167, 391)),
        ],
    ),
    (
        (3, 3000),
        [
            Ok((3, 3000)),
            Ok((1, 1000)),
            PAST,
            Ok((2124, 2124)),
            Ok((3000, 3)),
            Ok((3, 3)),
            LARGER,
            SMALL,
            SMALL,
            Ok((1, 1)),
            Ok((3, 3000)),
            Ok((3, 3000)),
            Ok((3, 3000)),
        ],
    ),
    (
        (7, 1),
        [
            Ok((7, 1)),
            SMALL,
            Ok((8, 1)),
            Ok((6, 6)),
            Ok((1, 7)),
            Ok((1, 1)),
            Ok((4, 1)),
            Ok((7, 1)),
            SMALL,
            Ok((1, 1)),
            Ok((7, 1)),
            Ok((7, 1)),
            Ok((677, 96)),
        ],
    ),
    (
        (7, 2),
        [
            Ok((7, 2)),
            SMALL,
            Ok((8, 2)),
            Ok((7, 7)),
            Ok((2, 7)),
            Ok((2, 2)),
            Ok((4, 1)),
            Ok((4, 1)),
            SMALL,
            Ok((1, 1)),
            Ok((7, 2)),
            Ok((7, 2)),
            Ok((478, 136)),
        ],
    ),
    (
        (7, 3),
        [
            Ok((7, 3)),
            SMALL,
            Ok((8, 3)),
            Ok((8, 8)),
            Ok((3, 7)),
            Ok((3, 3)),
            Ok((4, 2)),
            Ok((2, 1)),
            SMALL,
            Ok((1, 1)),
            Ok((7, 3)),
            Ok((7, 3)),
            Ok((391, 167)),
        ],
    ),
    (
        (3000, 1),
        [
            Ok((3000, 1)),
            SMALL,
            SMALL,
            Ok((2123, 2123)),
            Ok((1, 3000)),
            Ok((1, 1)),
            SMALL,
            Ok((3000, 1)),
            SMALL,
            Ok((1, 1)),
            Ok((3000, 1)),
            Ok((3000, 1)),
            Ok((3000, 1)),
        ],
    ),
    (
        (3000, 2),
        [
            Ok((3000, 2)),
            SMALL,
            SMALL,
            Ok((2123, 2123)),
            Ok((2, 3000)),
            Ok((2, 2)),
            SMALL,
            Ok((1500, 1)),
            SMALL,
            Ok((1, 1)),
            Ok((3000, 2)),
            Ok((3000, 2)),
            Ok((3000, 2)),
        ],
    ),
    (
        (3000, 3),
        [
            Ok((3000, 3)),
            SMALL,
            SMALL,
            Ok((2124, 2124)),
            Ok((3, 3000)),
            Ok((3, 3)),
            SMALL,
            Ok((1000, 1)),
            SMALL,
            Ok((1, 1)),
            Ok((3000, 3)),
            Ok((3000, 3)),
            Ok((3000, 3)),
        ],
    ),
];

/// The limits of these tests: a side of 3000 pixels, so that every master is
/// served whole, and an area of 256 × 256, so that no upscale is large.
///
/// # Errors
///
/// A limit is zero, which none is.
fn limits() -> Result<Limits, Box<dyn Error>> {
    let side = NonZero::new(3000).ok_or("a side is not zero")?;
    let area = NonZero::new(256 * 256).ok_or("an area is not zero")?;
    Ok(Limits::new(side, side, area))
}

/// Open the file of a master.
///
/// # Errors
///
/// The file is refused.
fn opened(master: &AwkwardMaster) -> Result<Box<dyn Master>, CodecError> {
    open_master(io::Cursor::new(master.file.clone()))
}

/// The answer to the image request `path`, and its body where it has one.
///
/// # Errors
///
/// The request does not parse, or the image does not decode or encode, or
/// the body states no size.
fn answered(master: &mut dyn Master, path: &str) -> Result<(Answer, Vec<u8>), Box<dyn Error>> {
    let request = ImageRequest::parse(path)?;
    let (width, height) = master.dimensions();
    let plan = match evaluate(&request, width, height, master.layout(), limits()?) {
        Ok(plan) => plan,
        Err(reason) => return Ok((Err(reason), Vec::new())),
    };
    let body = execute(master, &plan)?;
    Ok((Ok(stated_size(request.format, &body)?), body))
}

/// A request for every size and every tile the info.json of a master lists,
/// with the answer it is promised.
///
/// # Errors
///
/// A tile's side does not fit memory.
fn listed(master: &dyn Master) -> Result<Vec<(String, Answer)>, TryFromIntError> {
    let description = master.describe();
    let (width, height) = (description.width.get(), description.height.get());
    let mut requests: Vec<_> = description
        .sizes
        .iter()
        .map(|size| {
            let path = format!("full/{},{}/0/default.png", size.width, size.height);
            (path, Ok((size.width, size.height)))
        })
        .collect();
    for tiles in &description.tiles {
        for factor in &tiles.scale_factors {
            let across = tiles.width.saturating_mul(*factor);
            let down = tiles.height.unwrap_or(tiles.width).saturating_mul(*factor);
            for top in (0..height).step_by(down.try_into()?) {
                for left in (0..width).step_by(across.try_into()?) {
                    // A tile is cut at the image's edge, and what is left is
                    // divided by the factor and rounded up.
                    let columns = across.min(width.saturating_sub(left));
                    let rows = down.min(height.saturating_sub(top));
                    let size = (columns.div_ceil(*factor), rows.div_ceil(*factor));
                    let path = format!(
                        "{left},{top},{columns},{rows}/{},{}/0/default.png",
                        size.0, size.1
                    );
                    requests.push((path, Ok(size)));
                }
            }
        }
    }
    Ok(requests)
}

/// Regions of a picture of this size, each a corner and a size: the first
/// pixel, the last, the middle one, and all but the first row and column.
fn regions((width, height): (usize, usize)) -> [((usize, usize), (usize, usize)); 4] {
    let (right, bottom) = (width.saturating_sub(1), height.saturating_sub(1));
    [
        ((0, 0), (1, 1)),
        ((right, bottom), (1, 1)),
        ((right / 2, bottom / 2), (1, 1)),
        ((right.min(1), bottom.min(1)), (right.max(1), bottom.max(1))),
    ]
}

/// What a master answers to a request, as pixels.
///
/// # Errors
///
/// As [`answered`], or the answer is not a PNG.
fn pixels_of(master: &mut dyn Master, path: &str) -> Result<Pixels, Box<dyn Error>> {
    let (_, body) = answered(master, path)?;
    Pixels::of_png(&body)
}

#[test]
fn a_master_of_an_awkward_shape_is_served() {
    let shapes = ANSWERS.map(|(shape, _)| shape);
    assert!(awkward_shapes().eq(shapes), "each shape has its answers");
    for (shape, answers) in ANSWERS {
        for awkward in masters_of(shape).expect("the masters are built") {
            let name = &awkward.name;
            let mut master = opened(&awkward).expect("the master opens");

            // Its info.json's promises, then the table's.
            let promised = listed(master.as_ref()).expect("a tile fits memory");
            assert!(!promised.is_empty(), "{name} lists its own size");
            let asked = REQUESTS.map(str::to_owned).into_iter().zip(answers);
            for (path, expected) in promised.into_iter().chain(asked) {
                let (answer, _) = answered(master.as_mut(), &path).expect("the master is sound");
                assert_eq!(answer, expected, "{name}/{path}");
            }

            // Its pixels are those it was built of, whole and in part.
            let Some(samples) = &awkward.samples else {
                continue;
            };
            let whole = pixels_of(master.as_mut(), "full/max/0/default.png")
                .expect("the whole is a picture");
            assert_eq!(&whole.samples, samples, "{name}");
            for (corner, size) in regions((whole.width, whole.height)) {
                let path = format!(
                    "{},{},{},{}/max/0/default.png",
                    corner.0, corner.1, size.0, size.1
                );
                let part = pixels_of(master.as_mut(), &path).expect("the region is a picture");
                assert_eq!((part.width, part.height), size, "{name}/{path}");
                assert_eq!(part.samples, whole.cut(corner, size), "{name}/{path}");
            }
        }
    }
}
