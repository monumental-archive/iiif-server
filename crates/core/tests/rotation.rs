// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Rotation semantics: canvas growth, transparent corners for PNG, white
//! corners for JPEG, and every output pixel, pinned exactly.
//!
//! Quarter turns are compared with the unrotated source, rearranged here by
//! index arithmetic. The bilinear sampler is compared with the
//! `rgb_rotated_*.png` fixtures: each is this server's own response to the
//! request its test names, saved as served, so a change to the sampler's
//! arithmetic fails here until the fixtures and their lines in `SHA256SUMS`
//! are recorded again on purpose.

#![expect(
    clippy::decimal_literal_representation,
    clippy::indexing_slicing,
    clippy::integer_division,
    clippy::integer_division_remainder_used,
    clippy::missing_panics_doc,
    clippy::std_instead_of_core,
    clippy::unwrap_used,
    reason = "test and example code. A panic IS the failure signal here, so \
              `# Panics` sections and assertion messages would describe the \
              mechanism the harness works by; fixtures are indexed and \
              scaled with arithmetic over constants in the file above them. \
              The crate under test is held to every one of these."
)]

use std::{
    fs::File,
    io::{BufRead, BufReader, Cursor, Seek},
    path::PathBuf,
};

use iiif_core::{
    codec::open_master, eval::evaluate, grammar::ImageRequest, info::Limits, pipeline,
};

const LIMITS: Limits = Limits::new(8192, 8192, 67_108_864);

/// The region the pixel tests rotate: not square, so that swapped axes
/// show, and across a 256 px block edge, so that all three channels vary.
const REGION: &str = "200,150,120,150/max";

fn fixture(name: &str) -> File {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name);
    File::open(path).unwrap()
}

fn serve(path: &str) -> Vec<u8> {
    let mut master = open_master(fixture("rgb_pyramid.tif")).unwrap();
    let request = ImageRequest::parse(path).unwrap();
    let plan = evaluate(&request, 1024, 768, LIMITS).unwrap();
    pipeline::execute(master.as_mut(), &plan).unwrap()
}

/// A decoded PNG: what a client sees, whatever the compression chose.
struct Image {
    color: png::ColorType,
    /// Rows from the top, each a run of pixels, each pixel its channels.
    rows: Vec<Vec<Vec<u8>>>,
}

impl Image {
    fn decode(encoded: impl BufRead + Seek) -> Self {
        let mut reader = png::Decoder::new(encoded).read_info().unwrap();
        let mut data = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut data).unwrap();
        let rows = data
            .chunks_exact(info.line_size)
            .map(|row| {
                row.chunks_exact(info.color_type.samples())
                    .map(<[u8]>::to_vec)
                    .collect()
            })
            .collect();
        Self {
            color: info.color_type,
            rows,
        }
    }

    fn served(path: &str) -> Self {
        Self::decode(Cursor::new(serve(path)))
    }

    /// Width, then height.
    fn size(&self) -> (usize, usize) {
        (self.rows[0].len(), self.rows.len())
    }

    /// The same colour type at `width` × `height`, each pixel copied from
    /// the coordinates `source_of` gives for it.
    fn rearranged(
        &self,
        (width, height): (usize, usize),
        source_of: impl Fn(usize, usize) -> (usize, usize),
    ) -> Self {
        let rows = (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| {
                        let (source_x, source_y) = source_of(x, y);
                        self.rows[source_y][source_x].clone()
                    })
                    .collect()
            })
            .collect();
        Self {
            color: self.color,
            rows,
        }
    }

    /// Every byte equal. A failure shows the first pixel that differs, as
    /// `(x, y, got, expected)`, and how many do, where comparing the rows
    /// would print both images whole.
    fn assert_same_pixels(&self, expected: &Self) {
        assert_eq!(self.color, expected.color, "colour type");
        assert_eq!(self.size(), expected.size(), "canvas size");
        let (width, height) = self.size();
        let differing: Vec<_> = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .map(|(x, y)| (x, y, &self.rows[y][x], &expected.rows[y][x]))
            .filter(|&(_, _, got, wanted)| got != wanted)
            .collect();
        assert_eq!(differing.first(), None, "{} pixels differ", differing.len());
    }
}

fn assert_matches_recorded(degrees: &str, recorded: &str) {
    let rotated = Image::served(&format!("{REGION}/{degrees}/default.png"));
    let expected = Image::decode(BufReader::new(fixture(recorded)));
    rotated.assert_same_pixels(&expected);
}

#[test]
fn rotation_33_matches_recorded_pixels() {
    assert_matches_recorded("33", "rgb_rotated_33.png");
}

#[test]
fn rotation_45_matches_recorded_pixels() {
    assert_matches_recorded("45", "rgb_rotated_45.png");
}

#[test]
fn rotation_200_25_matches_recorded_pixels() {
    assert_matches_recorded("200.25", "rgb_rotated_200_25.png");
}

#[test]
fn rotation_90_turns_the_source_clockwise() {
    let source = Image::served(&format!("{REGION}/0/default.png"));
    let (width, height) = source.size();
    let expected = source.rearranged((height, width), |x, y| (y, height - 1 - x));
    Image::served(&format!("{REGION}/90/default.png")).assert_same_pixels(&expected);
}

#[test]
fn rotation_180_reverses_both_axes_of_the_source() {
    let source = Image::served(&format!("{REGION}/0/default.png"));
    let (width, height) = source.size();
    let expected = source.rearranged((width, height), |x, y| (width - 1 - x, height - 1 - y));
    Image::served(&format!("{REGION}/180/default.png")).assert_same_pixels(&expected);
}

#[test]
fn rotation_270_turns_the_source_anticlockwise() {
    let source = Image::served(&format!("{REGION}/0/default.png"));
    let (width, height) = source.size();
    let expected = source.rearranged((height, width), |x, y| (width - 1 - y, x));
    Image::served(&format!("{REGION}/270/default.png")).assert_same_pixels(&expected);
}

#[test]
fn rotation_360_is_the_source() {
    let source = Image::served(&format!("{REGION}/0/default.png"));
    Image::served(&format!("{REGION}/360/default.png")).assert_same_pixels(&source);
}

#[test]
fn rotation_45_png_has_grown_canvas_and_transparent_corners() {
    let image = Image::served("0,0,256,256/max/45/default.png");
    // 256×256 at 45°: the diagonal is 362.04, rounded up.
    assert_eq!(image.size(), (363, 363));
    assert_eq!(image.color, png::ColorType::Rgba);
    assert_eq!(image.rows[0][0], [0; 4], "top-left corner");
    assert_eq!(image.rows[181][181][3], 255, "center alpha");
}

#[test]
fn rotation_45_jpeg_has_white_corners() {
    let bytes = serve("0,0,256,256/max/45/default.jpg");
    let mut decoder = zune_jpeg::JpegDecoder::new(Cursor::new(&bytes));
    let pixels = decoder.decode().unwrap();
    assert_eq!(decoder.dimensions(), Some((363, 363)));
    // The corner's whole 8×8 block is outside the rotated frame, so it is
    // flat and no ringing reaches it.
    assert_eq!(pixels[..3], [255; 3], "top-left corner");
}

#[test]
fn gray_rotation_carries_alpha() {
    let image = Image::served("0,0,256,256/max/30/gray.png");
    assert_eq!(image.color, png::ColorType::GrayscaleAlpha);
    assert_eq!(image.rows[0][0], [0; 2], "top-left corner");
    let (width, height) = image.size();
    assert_eq!(image.rows[height / 2][width / 2][1], 255, "center alpha");
}
