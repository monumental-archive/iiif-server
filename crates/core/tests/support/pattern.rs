// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The pattern the committed RGB fixtures are drawn in: each pixel's value
//! says where in the source it came from.

/// The source pixel at `x`, `y`: red and green are the coordinates' low
/// bytes, and blue marks the 256 px block their second bytes name.
#[must_use = "this only computes the pixel: no image is compared with it here"]
pub(crate) const fn expected_pixel(x: u32, y: u32) -> [u8; 3] {
    let [red, column, ..] = x.to_le_bytes();
    let [green, row, ..] = y.to_le_bytes();
    let blue = column.wrapping_mul(64).wrapping_add(row.wrapping_mul(32));
    [red, green, blue]
}

/// The pixel at `x`, `y` of an image `width` pixels wide with `N` samples
/// to a pixel, or `None` outside it.
#[must_use = "this only copies the pixel out: it is compared with nothing here"]
pub(crate) fn pixel_at<const N: usize>(
    samples: &[u8],
    width: usize,
    x: usize,
    y: usize,
) -> Option<[u8; N]> {
    let (pixels, _) = samples.as_chunks();
    pixels.chunks(width).nth(y)?.get(x).copied()
}

/// Every pixel of an RGB image `width` × `height` is the source's, from the
/// source pixel `left`, `top` on.
#[track_caller]
pub(crate) fn assert_every_pixel(
    samples: &[u8],
    (width, height): (usize, usize),
    (left, top): (u32, u32),
) {
    let source: Vec<_> = (top..)
        .take(height)
        .flat_map(|y| (left..).take(width).map(move |x| (x, y)))
        .collect();
    let (pixels, partial) = samples.as_chunks();
    assert_eq!(
        (pixels.len(), partial.len()),
        (source.len(), 0),
        "whole pixels, and samples left over"
    );
    let differing = pixels
        .iter()
        .zip(source)
        .map(|(got, (x, y))| ((x, y), *got, expected_pixel(x, y)))
        .find(|&(_, got, expected)| got != expected);
    assert_eq!(differing, None, "(source x and y, got, expected)");
}
