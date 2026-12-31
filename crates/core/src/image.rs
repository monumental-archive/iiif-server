// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The in-memory raster model and the pure-compute transforms.
//!
//! A raster is 8-bit gray or RGB. Every other layout a master may have
//! (16-bit, planar, a palette, subsampled YCbCr) becomes one of the two as
//! the decoder layer reads it.

use core::{error::Error, fmt};

use num_traits::cast::ToPrimitive as _;

/// How a pixel's colour is laid out, one byte a sample.
///
/// It says nothing of alpha, which is the type's to say: a [`Raster`] has
/// none, and an [`AlphaRaster`] has one sample of it after each colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Layout {
    /// Single channel, 1 byte per pixel.
    Gray8,
    /// Three channels, RGB order, 3 bytes per pixel.
    Rgb8,
}

impl Layout {
    /// Samples in one colour (1 or 3).
    #[must_use = "this only counts the samples, and has no other effect"]
    #[inline]
    pub const fn channels(self) -> usize {
        match self {
            Self::Gray8 => 1,
            Self::Rgb8 => 3,
        }
    }

    /// Bytes a run of `pixels` opaque pixels side by side takes.
    #[must_use = "this only computes a length: no buffer is made or cut to it"]
    #[expect(
        clippy::as_conversions,
        reason = "widening `u32`/`u8` to `usize` for buffer indexing, lossless on \
              every target this ships to (musl x86_64 and aarch64). The \
              alternative is measurably worse and was measured: \
              `usize::try_from(w).unwrap()` trips `clippy::unwrap_used`, which \
              this same lint set forbids, so it trades one enabled \
              restriction for another and adds an error path that cannot \
              be reached."
    )]
    pub(crate) const fn run_len(self, pixels: u32) -> usize {
        (pixels as usize).saturating_mul(self.channels())
    }

    /// Bytes a tightly packed `width` × `height` buffer of opaque pixels
    /// takes.
    ///
    /// # Errors
    ///
    /// Those of [`packed_len`].
    pub(crate) fn buffer_len(self, width: u32, height: u32) -> Result<usize, RasterError> {
        packed_len(width, height, self.channels())
    }
}

/// Pixels in a `width` × `height` image. The product of two `u32` always
/// fits a `u64`.
pub(crate) fn pixel_count(width: u32, height: u32) -> u64 {
    u64::from(width).saturating_mul(u64::from(height))
}

/// Bytes a tightly packed `width` × `height` buffer takes, at `channels`
/// samples a pixel.
///
/// # Errors
///
/// Fails when the size overflows `usize` — the per-decode allocation
/// ceilings upstream make this unreachable in practice, but the
/// arithmetic stays checked.
fn packed_len(width: u32, height: u32, channels: usize) -> Result<usize, RasterError> {
    pixel_count(width, height)
        .to_usize()
        .and_then(|pixels| pixels.checked_mul(channels))
        .ok_or_else(|| RasterError("allocation size overflow".to_owned()))
}

/// Hold a buffer of `samples` to `width` × `height` pixels of `channels`
/// samples.
///
/// # Errors
///
/// Fails when the buffer is shorter or longer than that, or when that
/// overflows `usize`.
fn check_len(width: u32, height: u32, channels: usize, samples: usize) -> Result<(), RasterError> {
    let expected = packed_len(width, height, channels)?;
    if samples == expected {
        Ok(())
    } else {
        Err(RasterError(format!(
            "{width}×{height} pixels are {expected} samples, not {samples}"
        )))
    }
}

/// An owned, opaque 8-bit raster, tightly packed, row-major. Its buffer
/// holds every pixel it declares and nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raster {
    /// Width in pixels.
    width: u32,
    /// Height in pixels.
    height: u32,
    /// What the samples of one pixel are.
    layout: Layout,
    /// Row-major samples, tightly packed.
    data: Vec<u8>,
}

/// An owned 8-bit raster with an alpha sample after each pixel's colour,
/// tightly packed, row-major. Its buffer holds every pixel it declares and
/// nothing else.
///
/// It has two producers. A master may carry alpha, and is flattened over
/// white as it is decoded. Arbitrary rotation leaves the corners of its
/// canvas transparent, per the spec's recommendation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlphaRaster {
    /// Width in pixels.
    width: u32,
    /// Height in pixels.
    height: u32,
    /// What the samples of one pixel's colour are.
    layout: Layout,
    /// Row-major samples, tightly packed, each colour followed by its
    /// alpha.
    data: Vec<u8>,
}

/// A picture once it is turned: opaque, or with transparent corners.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Picture {
    /// Every pixel is opaque.
    Opaque(Raster),
    /// Each pixel has its own alpha.
    Alpha(AlphaRaster),
}

/// Pixel-geometry or buffer-consistency failure inside the pipeline —
/// always an internal bug or a decoder contract violation, never a client
/// error.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RasterError(pub String);

impl fmt::Display for RasterError {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "raster error: {}", self.0)
    }
}

impl Error for RasterError {}

/// BT.601 luma of one RGB pixel, by libjpeg's weights: 0.299, 0.587 and
/// 0.114 as counts of 1/65536, which add up to one.
fn luma_of(red: u8, green: u8, blue: u8) -> u8 {
    let weighted = u32::from(red)
        .saturating_mul(19_595)
        .saturating_add(u32::from(green).saturating_mul(38_470))
        .saturating_add(u32::from(blue).saturating_mul(7_471));
    // Half of one more, so that the shift rounds to nearest.
    u8::try_from(weighted.saturating_add(0x8000) >> 16_i32).unwrap_or(255)
}

/// One gray sample at the 50% threshold: black below it, white from it on.
const fn black_or_white(gray: u8) -> u8 {
    if gray >= 128 { 255 } else { 0 }
}

/// One channel of source-over-white compositing.
fn composite_channel(value: u8, alpha: u8) -> u8 {
    let covered = u16::from(value).saturating_mul(u16::from(alpha));
    let white = 255_u16.saturating_mul(u16::from(u8::MAX.saturating_sub(alpha)));
    let numerator = covered.saturating_add(white).saturating_add(127);
    u8::try_from(numerator / 255).unwrap_or(255)
}

/// The value `distance` of the way from `from` to `to`. The distance is a
/// count of 1/65536, and so is the answer, in the unit the two are in.
const fn between(from: u64, to: u64, distance: u64) -> u64 {
    from.saturating_mul(0x1_0000_u64.saturating_sub(distance))
        .saturating_add(to.saturating_mul(distance))
}

/// One channel sampled between four neighbouring pixels: top left, top
/// right, bottom left, bottom right.
///
/// `fx` and `fy` are how far the sample lies towards the right and the
/// bottom, each a count of 1/65536 of a pixel.
#[inline]
fn bilinear(corners: [u8; 4], fx: u64, fy: u64) -> u8 {
    let [top_left, top_right, bottom_left, bottom_right] = corners.map(u64::from);
    let upper = between(top_left, top_right, fx);
    let lower = between(bottom_left, bottom_right, fx);
    // Two blends leave 32 fractional bits, rounded to nearest once.
    let value = between(upper, lower, fy).saturating_add(0x8000_0000) >> 32_i32;
    u8::try_from(value).unwrap_or(255)
}

/// The rows of `samples`, `width` pixels each, turned a quarter turn
/// clockwise: each column, read from the bottom, is a row.
fn turned_clockwise<const CHANNELS: usize>(samples: &[u8], width: usize) -> Vec<u8> {
    let (pixels, _) = samples.as_chunks::<CHANNELS>();
    let mut turned = Vec::with_capacity(pixels.len());
    for column in 0..width {
        turned.extend(pixels.iter().skip(column).step_by(width).rev());
    }
    turned.into_flattened()
}

/// Reverse the order of the pixels in `samples`, each pixel's own
/// samples kept in theirs.
const fn reverse_pixels(samples: &mut [u8], layout: Layout) {
    match layout {
        Layout::Gray8 => samples.reverse(),
        Layout::Rgb8 => samples.as_chunks_mut::<3>().0.reverse(),
    }
}

/// Whether `count` pixels from `start` on end within `limit`.
fn fits(start: u32, count: u32, limit: u32) -> bool {
    start.checked_add(count).is_some_and(|end| end <= limit)
}

/// A source rectangle for [`Raster::blit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CopyRect {
    /// Left edge in the source raster.
    pub src_x: u32,
    /// Top edge in the source raster.
    pub src_y: u32,
    /// Copied width in pixels.
    pub width: u32,
    /// Copied height in pixels.
    pub height: u32,
}

impl Raster {
    /// A raster over samples that are already laid out, row-major and
    /// tightly packed.
    ///
    /// # Errors
    ///
    /// Fails unless `data` is exactly `width * height` pixels of `layout`.
    #[inline]
    pub fn new(
        width: u32,
        height: u32,
        layout: Layout,
        data: Vec<u8>,
    ) -> Result<Self, RasterError> {
        check_len(width, height, layout.channels(), data.len())?;
        Ok(Self {
            width,
            height,
            layout,
            data,
        })
    }

    /// Width in pixels.
    #[must_use = "this only reads the width, and has no other effect"]
    #[inline]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use = "this only reads the height, and has no other effect"]
    #[inline]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// What the samples of one pixel are.
    #[must_use = "this only reads the layout, and has no other effect"]
    #[inline]
    pub const fn layout(&self) -> Layout {
        self.layout
    }

    /// The raw row-major sample buffer.
    #[must_use = "this only lends the samples, and has no other effect"]
    #[inline]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The raw sample buffer, for a decoder to fill.
    pub(crate) const fn data_mut(&mut self) -> &mut [u8] {
        self.data.as_mut_slice()
    }

    /// Allocate a zeroed raster.
    ///
    /// # Errors
    ///
    /// Fails when the buffer's size overflows `usize`.
    pub(crate) fn zeroed(width: u32, height: u32, layout: Layout) -> Result<Self, RasterError> {
        let samples = layout.buffer_len(width, height)?;
        Ok(Self {
            width,
            height,
            layout,
            data: vec![0; samples],
        })
    }

    /// Allocate a zeroed raster with the same pixel layout.
    ///
    /// # Errors
    ///
    /// Fails when `width * height * channels` overflows `usize`.
    #[inline]
    pub fn zeroed_like(&self, width: u32, height: u32) -> Result<Self, RasterError> {
        Self::zeroed(width, height, self.layout)
    }

    /// Copy `rect` of `src` into this raster at (`dst_x`, `dst_y`).
    /// Layouts must match.
    ///
    /// # Errors
    ///
    /// Fails when the rectangles fall outside either raster, or the pixel
    /// layouts differ.
    #[inline]
    #[expect(
        clippy::as_conversions,
        reason = "widening `u32`/`u8` to `usize` for buffer indexing, lossless on \
              every target this ships to (musl x86_64 and aarch64). The \
              alternative is measurably worse and was measured: \
              `usize::try_from(w).unwrap()` trips `clippy::unwrap_used`, which \
              this same lint set forbids, so it trades one enabled \
              restriction for another and adds an error path that cannot \
              be reached."
    )]
    pub fn blit(
        &mut self,
        src: &Self,
        rect: CopyRect,
        dst_x: u32,
        dst_y: u32,
    ) -> Result<(), RasterError> {
        if self.layout != src.layout {
            return Err(RasterError(
                "blit between different pixel layouts".to_owned(),
            ));
        }
        let CopyRect {
            src_x,
            src_y,
            width,
            height,
        } = rect;
        let inside = fits(src_x, width, src.width)
            && fits(src_y, height, src.height)
            && fits(dst_x, width, self.width)
            && fits(dst_y, height, self.height);
        if !inside {
            return Err(RasterError("blit rectangle out of bounds".to_owned()));
        }
        // Nothing to copy, and a raster without columns has no rows to walk.
        if width == 0 {
            return Ok(());
        }
        let layout = self.layout;
        let copied = layout.run_len(width);
        let src_left = layout.run_len(src_x);
        let dst_left = layout.run_len(dst_x);
        let src_rows = src
            .data
            .chunks_exact(layout.run_len(src.width))
            .skip(src_y as usize)
            .take(height as usize);
        let dst_rows = self
            .data
            .chunks_exact_mut(layout.run_len(self.width))
            .skip(dst_y as usize);
        for (dst_row, src_row) in dst_rows.zip(src_rows) {
            let (_, dst_tail) = dst_row.split_at_mut(dst_left);
            let (_, src_tail) = src_row.split_at(src_left);
            let (dst_run, _) = dst_tail.split_at_mut(copied);
            let (src_run, _) = src_tail.split_at(copied);
            dst_run.copy_from_slice(src_run);
        }
        Ok(())
    }

    /// Mirror on the vertical axis (left↔right), in the buffer it came in.
    #[must_use = "this takes the raster, so dropping the mirrored one loses the picture"]
    #[inline]
    pub fn mirror(mut self) -> Self {
        // A raster without columns has no rows to walk.
        if self.width == 0 {
            return self;
        }
        for row in self.data.chunks_exact_mut(self.layout.run_len(self.width)) {
            reverse_pixels(row, self.layout);
        }
        self
    }

    /// Rotate clockwise by the given number of quarter turns (0–3).
    #[must_use = "this takes the raster, so dropping the turned one loses the picture"]
    #[inline]
    pub fn rotate_quarters(self, quarters: u8) -> Self {
        match quarters % 4 {
            1 => self.rotated_90(),
            2 => self.rotated_180(),
            3 => self.rotated_90().rotated_180(),
            _ => self,
        }
    }

    /// This raster turned a quarter turn clockwise, as a new raster.
    ///
    /// Allocates: the destination has the source's dimensions swapped, so
    /// it cannot be done in place.
    #[expect(
        clippy::as_conversions,
        reason = "widening `u32`/`u8` to `usize` for buffer indexing, lossless on \
              every target this ships to (musl x86_64 and aarch64). The \
              alternative is measurably worse and was measured: \
              `usize::try_from(w).unwrap()` trips `clippy::unwrap_used`, which \
              this same lint set forbids, so it trades one enabled \
              restriction for another and adds an error path that cannot \
              be reached."
    )]
    fn rotated_90(self) -> Self {
        let width = self.width as usize;
        let data = match self.layout {
            Layout::Gray8 => turned_clockwise::<1>(&self.data, width),
            Layout::Rgb8 => turned_clockwise::<3>(&self.data, width),
        };
        Self {
            width: self.height,
            height: self.width,
            layout: self.layout,
            data,
        }
    }

    /// This raster turned a half turn, in the buffer it came in.
    ///
    /// A half turn preserves the dimensions, so it is a pixel reversal
    /// and needs no second buffer.
    const fn rotated_180(mut self) -> Self {
        reverse_pixels(self.data.as_mut_slice(), self.layout);
        self
    }

    /// Convert to grayscale (BT.601 luma), a no-op for gray input.
    #[must_use = "this takes the raster, so dropping the gray one loses the picture"]
    #[inline]
    pub fn into_gray(self) -> Self {
        match self.layout {
            Layout::Gray8 => self,
            Layout::Rgb8 => {
                let (pixels, _) = self.data.as_chunks::<3>();
                let data = pixels
                    .iter()
                    .map(|&[red, green, blue]| luma_of(red, green, blue))
                    .collect();
                Self {
                    layout: Layout::Gray8,
                    data,
                    ..self
                }
            }
        }
    }

    /// Convert to bitonal: grayscale, then a 50% threshold to pure
    /// black/white.
    #[must_use = "this takes the raster, so dropping the bitonal one loses the picture"]
    #[inline]
    pub fn into_bitonal(self) -> Self {
        let mut gray = self.into_gray();
        for sample in &mut gray.data {
            *sample = black_or_white(*sample);
        }
        gray
    }

    /// Rotate clockwise by an arbitrary angle. The canvas grows to hold
    /// the rotated bounds; uncovered corners are transparent (the spec's
    /// recommendation) — hence the alpha output. Bilinear sampling.
    ///
    /// # Errors
    ///
    /// Fails when the canvas is too large to allocate.
    #[inline]
    pub fn rotate_arbitrary(self, degrees: f64) -> Result<AlphaRaster, RasterError> {
        match self.layout {
            Layout::Gray8 => self.turned_by::<1>(degrees),
            Layout::Rgb8 => self.turned_by::<3>(degrees),
        }
    }

    /// [`Self::rotate_arbitrary`] for a layout of `CHANNELS` samples.
    ///
    /// # Errors
    ///
    /// Those of [`Self::rotate_arbitrary`].
    #[expect(
        clippy::as_conversions,
        reason = "widening `u32`/`u8` to `usize` for buffer indexing, lossless on \
              every target this ships to (musl x86_64 and aarch64). The \
              alternative is measurably worse and was measured: \
              `usize::try_from(w).unwrap()` trips `clippy::unwrap_used`, which \
              this same lint set forbids, so it trades one enabled \
              restriction for another and adds an error path that cannot \
              be reached."
    )]
    fn turned_by<const CHANNELS: usize>(&self, degrees: f64) -> Result<AlphaRaster, RasterError> {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let src_w = f64::from(self.width);
        let src_h = f64::from(self.height);
        let out_w = src_h.mul_add(sin.abs(), src_w * cos.abs()).ceil().max(1.0);
        let out_h = src_h.mul_add(cos.abs(), src_w * sin.abs()).ceil().max(1.0);
        let canvas_w = out_w.to_u32().unwrap_or(u32::MAX);
        let canvas_h = out_h.to_u32().unwrap_or(u32::MAX);
        let with_alpha = CHANNELS.saturating_add(1);
        let mut data = vec![0; packed_len(canvas_w, canvas_h, with_alpha)?];
        // A pixel's centre is at a whole number, so the source reaches half a
        // pixel past its first and last centres, edges included.
        let across = -0.5_f64..=src_w - 0.5_f64;
        let down = -0.5_f64..=src_h - 0.5_f64;
        let (pixels, _) = self.data.as_chunks::<CHANNELS>();
        let columns = self.width as usize;
        let last_column = columns.saturating_sub(1);
        let last_row = (self.height as usize).saturating_sub(1);
        let pixel = |x: usize, y: usize| pixels.get(y.saturating_mul(columns).saturating_add(x));
        // The colour at a point of the source, or none outside its frame.
        let colour_at = |sx: f64, sy: f64| -> Option<[u8; CHANNELS]> {
            if !across.contains(&sx) || !down.contains(&sy) {
                return None;
            }
            let [(x0, fx), (y0, fy)] = [sx, sy].map(|position| {
                // Before the first centre there is no pixel to blend with.
                let steps = (position.max(0.0) * 65_536.0_f64).to_u64().unwrap_or(0);
                ((steps >> 16_i32).to_usize().unwrap_or(0), steps & 0xFFFF)
            });
            let x1 = x0.saturating_add(1).min(last_column);
            let y1 = y0.saturating_add(1).min(last_row);
            let mut colour = *pixel(x0, y0)?;
            let others = pixel(x1, y0)?
                .iter()
                .zip(pixel(x0, y1)?)
                .zip(pixel(x1, y1)?);
            for (sample, ((&top_right, &bottom_left), &bottom_right)) in
                colour.iter_mut().zip(others)
            {
                *sample = bilinear([*sample, top_right, bottom_left, bottom_right], fx, fy);
            }
            Some(colour)
        };
        // Inverse map: a canvas pixel's offset from the canvas's centre is
        // turned back by -θ, and is then its offset from the source's. The
        // part owed to the first column's offset is the same on every row.
        let dx = 0.5_f64 - out_w / 2.0_f64;
        let (across_x, across_y) = (dx * cos, -(dx * sin));
        let canvas_row = (canvas_w as usize).saturating_mul(with_alpha);
        for (oy, row) in (0..canvas_h).zip(data.chunks_exact_mut(canvas_row)) {
            let dy = f64::from(oy) + 0.5_f64 - out_h / 2.0_f64;
            let (down_x, down_y) = (dy * sin, dy * cos);
            let mut sx = across_x + down_x + src_w / 2.0_f64 - 0.5_f64;
            let mut sy = across_y + down_y + src_h / 2.0_f64 - 0.5_f64;
            for turned in row.chunks_exact_mut(with_alpha) {
                // Outside the frame the canvas stays transparent.
                if let Some(colour) = colour_at(sx, sy) {
                    let (colours, alpha) = turned.split_at_mut(CHANNELS);
                    colours.copy_from_slice(&colour);
                    alpha.fill(255);
                }
                // One column on is one whole step along the turned row.
                sx += cos;
                sy -= sin;
            }
        }
        Ok(AlphaRaster {
            width: canvas_w,
            height: canvas_h,
            layout: self.layout,
            data,
        })
    }
}

impl AlphaRaster {
    /// A raster over samples that are already laid out, row-major and
    /// tightly packed, an alpha sample after each colour of `layout`.
    ///
    /// # Errors
    ///
    /// Fails unless `data` is exactly `width * height` such pixels.
    #[inline]
    pub fn new(
        width: u32,
        height: u32,
        layout: Layout,
        data: Vec<u8>,
    ) -> Result<Self, RasterError> {
        check_len(
            width,
            height,
            layout.channels().saturating_add(1),
            data.len(),
        )?;
        Ok(Self {
            width,
            height,
            layout,
            data,
        })
    }

    /// Width in pixels.
    #[must_use = "this only reads the width, and has no other effect"]
    #[inline]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use = "this only reads the height, and has no other effect"]
    #[inline]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// What the samples of one pixel's colour are.
    #[must_use = "this only reads the layout, and has no other effect"]
    #[inline]
    pub const fn layout(&self) -> Layout {
        self.layout
    }

    /// The raw row-major sample buffer.
    #[must_use = "this only lends the samples, and has no other effect"]
    #[inline]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Convert to grayscale (BT.601 luma), a no-op for gray input. Alpha
    /// is kept as it is.
    #[must_use = "this takes the raster, so dropping the gray one loses the picture"]
    #[inline]
    pub fn into_gray(self) -> Self {
        match self.layout {
            Layout::Gray8 => self,
            Layout::Rgb8 => {
                let (pixels, _) = self.data.as_chunks::<4>();
                let data = pixels
                    .iter()
                    .flat_map(|&[red, green, blue, alpha]| [luma_of(red, green, blue), alpha])
                    .collect();
                Self {
                    layout: Layout::Gray8,
                    data,
                    ..self
                }
            }
        }
    }

    /// Convert to bitonal: grayscale, then a 50% threshold to pure
    /// black/white. Alpha is kept as it is.
    #[must_use = "this takes the raster, so dropping the bitonal one loses the picture"]
    #[inline]
    pub fn into_bitonal(self) -> Self {
        let mut gray = self.into_gray();
        for [sample, _] in gray.data.as_chunks_mut::<2>().0 {
            *sample = black_or_white(*sample);
        }
        gray
    }

    /// This picture composited over a white background.
    #[must_use = "this raster keeps its alpha: only the one returned is without it"]
    #[inline]
    pub fn flatten_over_white(&self) -> Raster {
        self.flattened(composite_channel)
    }

    /// [`Self::flatten_over_white`] of a picture whose colours are already
    /// multiplied by their alpha. One that is more than its alpha, which no
    /// colour so multiplied is, comes out white.
    #[must_use = "this raster keeps its alpha: only the one returned is without it"]
    #[inline]
    pub fn flatten_multiplied_over_white(&self) -> Raster {
        self.flattened(|value, alpha| value.saturating_add(u8::MAX.saturating_sub(alpha)))
    }

    /// This picture without its alpha, each sample of a colour being what
    /// `composite` makes of it and that.
    fn flattened(&self, composite: impl Fn(u8, u8) -> u8) -> Raster {
        let data = match self.layout {
            Layout::Gray8 => {
                let (pixels, _) = self.data.as_chunks::<2>();
                pixels
                    .iter()
                    .map(|&[gray, alpha]| composite(gray, alpha))
                    .collect()
            }
            Layout::Rgb8 => {
                let (pixels, _) = self.data.as_chunks::<4>();
                pixels
                    .iter()
                    .flat_map(|&[red, green, blue, alpha]| {
                        [red, green, blue].map(|value| composite(value, alpha))
                    })
                    .collect()
            }
        };
        Raster {
            width: self.width,
            height: self.height,
            layout: self.layout,
            data,
        }
    }
}

impl Picture {
    /// Convert to grayscale (BT.601 luma), a no-op for gray input. Alpha
    /// is kept as it is.
    #[must_use = "this takes the picture, so dropping the gray one loses it"]
    #[inline]
    pub fn into_gray(self) -> Self {
        match self {
            Self::Opaque(raster) => Self::Opaque(raster.into_gray()),
            Self::Alpha(raster) => Self::Alpha(raster.into_gray()),
        }
    }

    /// Convert to bitonal: grayscale, then a 50% threshold to pure
    /// black/white. Alpha is kept as it is.
    #[must_use = "this takes the picture, so dropping the bitonal one loses it"]
    #[inline]
    pub fn into_bitonal(self) -> Self {
        match self {
            Self::Opaque(raster) => Self::Opaque(raster.into_bitonal()),
            Self::Alpha(raster) => Self::Alpha(raster.into_bitonal()),
        }
    }
}

#[cfg(test)]
mod tests;
