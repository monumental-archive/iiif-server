// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Rotation semantics: canvas growth, transparent corners for PNG, white
//! corners for JPEG, and every output pixel, pinned exactly.
//!
//! Quarter turns are compared with the unrotated source, rearranged here pixel
//! by pixel. The bilinear sampler is compared with the
//! `rgb_rotated_*.png` fixtures: each is this server's own response to the
//! request its test names, saved as served, so a change to the sampler's
//! arithmetic fails here until the fixtures are recorded again on purpose.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

#[path = "support/png_image.rs"]
pub mod png_image;
#[path = "support/serving.rs"]
pub mod serving;

use core::error::Error;
use std::io::{self, BufRead, BufReader, Seek};

use iiif_core::image::{AlphaRaster, Layout};
use png::{ColorType, DecodingError};
use zune_jpeg::JpegDecoder;

use crate::{
    png_image::decode_png,
    serving::{fixture, serve},
};

const MASTER: &str = "rgb_pyramid.tif";

/// The region the pixel tests rotate: not square, so that swapped axes
/// show, and across a 256 px block edge, so that all three channels vary.
const REGION: &str = "200,150,120,150/max";

/// A decoded PNG: what a client sees, whatever the compression chose.
struct Image {
    color: ColorType,
    /// Rows from the top, each a run of pixels, each pixel its channels.
    rows: Vec<Vec<Vec<u8>>>,
}

impl Image {
    /// Rows of `line_size` 8-bit samples, tightly packed.
    fn packed(color: ColorType, line_size: usize, samples: &[u8]) -> Self {
        let rows = samples
            .chunks_exact(line_size)
            .map(|row| {
                row.chunks_exact(color.samples())
                    .map(<[u8]>::to_vec)
                    .collect()
            })
            .collect();
        Self { color, rows }
    }

    /// # Errors
    ///
    /// The bytes are not a PNG the decoder accepts.
    fn decode(encoded: impl BufRead + Seek) -> Result<Self, DecodingError> {
        let (info, samples) = decode_png(encoded)?;
        Ok(Self::packed(info.color_type, info.line_size, &samples))
    }

    /// # Errors
    ///
    /// The request is not served, or the answer is not a PNG.
    fn served(path: &str) -> Result<Self, Box<dyn Error>> {
        Ok(Self::decode(io::Cursor::new(serve(MASTER, path)?))?)
    }

    /// # Errors
    ///
    /// The fixture `name` is missing, or is not a PNG.
    fn recorded(name: &str) -> Result<Self, Box<dyn Error>> {
        Ok(Self::decode(BufReader::new(fixture(name)?))?)
    }

    /// Width, then height.
    fn size(&self) -> (usize, usize) {
        (self.rows.first().map_or(0, Vec::len), self.rows.len())
    }

    fn pixel(&self, x: usize, y: usize) -> Option<&[u8]> {
        self.rows.get(y)?.get(x).map(Vec::as_slice)
    }

    /// The same image a quarter turn clockwise: each column, read from the
    /// bottom, is a row.
    fn turned_clockwise(&self) -> Self {
        let (width, _) = self.size();
        let mut rows = vec![Vec::new(); width];
        for row in self.rows.iter().rev() {
            for (turned, pixel) in rows.iter_mut().zip(row) {
                turned.push(pixel.clone());
            }
        }
        Self {
            color: self.color,
            rows,
        }
    }

    /// Every byte equal. A failure shows the first pixel that differs, as
    /// `(x, y, got, expected)`, and how many do, where comparing the rows
    /// would print both images whole.
    #[track_caller]
    fn assert_same_pixels(&self, expected: &Self) {
        assert_eq!(self.color, expected.color, "colour type");
        assert_eq!(self.size(), expected.size(), "canvas size");
        let differing: Vec<_> = self
            .rows
            .iter()
            .zip(&expected.rows)
            .enumerate()
            .flat_map(|(y, (row, expected_row))| {
                row.iter()
                    .zip(expected_row)
                    .enumerate()
                    .map(move |(x, (got, wanted))| (x, y, got, wanted))
            })
            .filter(|&(_, _, got, wanted)| got != wanted)
            .collect();
        assert_eq!(differing.first(), None, "{} pixels differ", differing.len());
    }
}

#[test]
fn rotation_33_matches_recorded_pixels() {
    let rotated =
        Image::served(&format!("{REGION}/33/default.png")).expect("the rotation is served");
    let recorded = Image::recorded("rgb_rotated_33.png").expect("the fixture is committed");
    rotated.assert_same_pixels(&recorded);
}

#[test]
fn rotation_45_matches_recorded_pixels() {
    let rotated =
        Image::served(&format!("{REGION}/45/default.png")).expect("the rotation is served");
    let recorded = Image::recorded("rgb_rotated_45.png").expect("the fixture is committed");
    rotated.assert_same_pixels(&recorded);
}

#[test]
fn rotation_200_25_matches_recorded_pixels() {
    let rotated =
        Image::served(&format!("{REGION}/200.25/default.png")).expect("the rotation is served");
    let recorded = Image::recorded("rgb_rotated_200_25.png").expect("the fixture is committed");
    rotated.assert_same_pixels(&recorded);
}

#[test]
fn rotation_90_turns_the_source_clockwise() {
    let source = Image::served(&format!("{REGION}/0/default.png")).expect("the source is served");
    let rotated =
        Image::served(&format!("{REGION}/90/default.png")).expect("the rotation is served");
    rotated.assert_same_pixels(&source.turned_clockwise());
}

#[test]
fn rotation_180_reverses_both_axes_of_the_source() {
    let source = Image::served(&format!("{REGION}/0/default.png")).expect("the source is served");
    let rotated =
        Image::served(&format!("{REGION}/180/default.png")).expect("the rotation is served");
    rotated.assert_same_pixels(&source.turned_clockwise().turned_clockwise());
}

#[test]
fn rotation_270_turns_the_source_anticlockwise() {
    let source = Image::served(&format!("{REGION}/0/default.png")).expect("the source is served");
    let rotated =
        Image::served(&format!("{REGION}/270/default.png")).expect("the rotation is served");
    rotated.assert_same_pixels(
        &source
            .turned_clockwise()
            .turned_clockwise()
            .turned_clockwise(),
    );
}

#[test]
fn rotation_360_is_the_source() {
    let source = Image::served(&format!("{REGION}/0/default.png")).expect("the source is served");
    let rotated =
        Image::served(&format!("{REGION}/360/default.png")).expect("the rotation is served");
    rotated.assert_same_pixels(&source);
}

#[test]
fn rotation_45_png_has_grown_canvas_and_transparent_corners() {
    let image = Image::served("0,0,256,256/max/45/default.png").expect("the rotation is served");
    // 256×256 at 45°: the diagonal is 362.04, rounded up.
    assert_eq!(image.size(), (363, 363));
    assert_eq!(image.color, ColorType::Rgba);
    assert_eq!(
        image.pixel(0, 0),
        Some([0; 4].as_slice()),
        "top-left corner"
    );
    let center = image.pixel(181, 181).expect("inside the canvas");
    assert_eq!(center.last(), Some(&255), "center alpha");
}

#[test]
fn rotation_45_jpeg_has_white_corners() {
    let bytes = serve(MASTER, "0,0,256,256/max/45/default.jpg").expect("the rotation is served");
    let mut decoder = JpegDecoder::new(io::Cursor::new(&bytes));
    let pixels = decoder.decode().expect("the answer is a JPEG");
    assert_eq!(decoder.dimensions(), Some((363, 363)));
    // The corner's whole 8×8 block is outside the rotated frame, so it is
    // flat and no ringing reaches it.
    assert_eq!(pixels.first_chunk(), Some(&[255; 3]), "top-left corner");
}

#[test]
fn gray_rotation_carries_alpha() {
    let image = Image::served("0,0,256,256/max/30/gray.png").expect("the rotation is served");
    assert_eq!(image.color, ColorType::GrayscaleAlpha);
    assert_eq!(
        image.pixel(0, 0),
        Some([0; 2].as_slice()),
        "top-left corner"
    );
    // 256×256 at 30°: each side is 349.70, rounded up.
    assert_eq!(image.size(), (350, 350));
    let center = image.pixel(175, 175).expect("inside the canvas");
    assert_eq!(center.last(), Some(&255), "center alpha");
}

#[test]
fn a_bitonal_image_at_an_angle_is_black_and_white() {
    let image = Image::served("0,0,256,256/max/33/bitonal.png").expect("the rotation is served");
    assert_eq!(image.color, ColorType::GrayscaleAlpha);
    let mut inside: Vec<u8> = image
        .rows
        .iter()
        .flatten()
        .filter(|pixel| pixel.last() == Some(&255))
        .filter_map(|pixel| pixel.first().copied())
        .collect();
    inside.sort_unstable();
    inside.dedup();
    assert_eq!(inside, [0, 255]);
}

#[test]
fn a_gray_image_at_an_angle_is_the_gray_of_the_turned_image() {
    let turned = Image::served("0,0,256,256/max/33/default.png").expect("the rotation is served");
    // 256×256 at 33°: each side is 354.13, rounded up.
    assert_eq!(turned.size(), (355, 355));
    let expected = AlphaRaster::new(355, 355, Layout::Rgb8, turned.rows.concat().concat())
        .expect("every pixel has its alpha")
        .into_gray();
    let gray = Image::served("0,0,256,256/max/33/gray.png").expect("the rotation is served");
    gray.assert_same_pixels(&Image::packed(
        ColorType::GrayscaleAlpha,
        355 * 2,
        expected.data(),
    ));
}
