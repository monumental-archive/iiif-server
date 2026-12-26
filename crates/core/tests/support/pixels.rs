// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The pixels an answer holds, and a part cut from them.

use core::error::Error;
use std::io;

use crate::png_image::decode_png;

/// The picture an answer holds.
pub(crate) struct Pixels {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// Bytes to a row.
    pub row: usize,
    /// Bytes to a pixel.
    pub pixel: usize,
    /// Every sample, row by row.
    pub samples: Vec<u8>,
}

impl Pixels {
    /// The picture a PNG of 8-bit samples holds.
    ///
    /// # Errors
    ///
    /// The bytes are not a PNG, or its sides do not fit memory.
    pub(crate) fn of_png(answer: &[u8]) -> Result<Self, Box<dyn Error>> {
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
    pub(crate) fn cut(
        &self,
        (left, top): (usize, usize),
        (width, height): (usize, usize),
    ) -> Vec<u8> {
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
