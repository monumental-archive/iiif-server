// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The in-memory raster model and the pure-compute transforms.
//!
//! M0 ships 8-bit gray and RGB; the M2 source-format matrix widens input
//! handling (16-bit, planar, subsampled YCbCr) at the decoder layer, which
//! normalizes to these working rasters.

use core::{error::Error, fmt};

use num_traits::cast::ToPrimitive as _;

/// How a pixel's samples are laid out in a [`Raster`], one byte each.
///
/// Alpha has two producers. A PNG master may carry it, and is flattened
/// over white as it is opened. Arbitrary rotation makes its out-of-frame
/// corners transparent, per the spec's recommendation, and only the
/// encoders see that (PNG and WebP keep it; the opaque formats composite
/// over white).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Layout {
    /// Single channel, 1 byte per pixel.
    Gray8,
    /// Three channels, RGB order, 3 bytes per pixel.
    Rgb8,
    /// Gray + alpha, 2 bytes per pixel.
    GrayA8,
    /// RGB + alpha, 4 bytes per pixel.
    Rgba8,
}

impl Layout {
    /// Samples per pixel (1, 2, 3 or 4).
    #[must_use]
    #[inline]
    pub const fn channels(self) -> usize {
        match self {
            Self::Gray8 => 1,
            Self::GrayA8 => 2,
            Self::Rgb8 => 3,
            Self::Rgba8 => 4,
        }
    }

    /// Whether the last sample of each pixel is its alpha.
    #[must_use]
    #[inline]
    pub const fn has_alpha(self) -> bool {
        match self {
            Self::Gray8 | Self::Rgb8 => false,
            Self::GrayA8 | Self::Rgba8 => true,
        }
    }
}

/// An owned 8-bit raster, tightly packed, row-major.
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

#[expect(
    clippy::missing_trait_methods,
    reason = "unsatisfiable on stable, measured with rustc rather than argued: \
              `provide` is E0658 `error_generic_member_access`, and \
              `type_id` is E0658 `error_type_id` — \"this is memory-unsafe \
              to override in user code\". `source` is implemented where \
              this type has one; `description` and `cause` are deprecated \
              and are left to the standard library's own implementations."
)]
impl Error for RasterError {}

/// BT.601 luma of one RGB pixel.
fn luma_of(red: u8, green: u8, blue: u8) -> u8 {
    let luma = 0.114_f64.mul_add(
        f64::from(blue),
        0.587_f64.mul_add(f64::from(green), 0.299 * f64::from(red)),
    );
    luma.round().clamp(0.0, 255.0).to_u8().unwrap_or(255)
}

/// One channel of source-over-white compositing.
#[expect(
    clippy::integer_division,
    clippy::integer_division_remainder_used,
    reason = "the 8-bit composite divide, as above: rounding is carried \
              in the numerator and the truncation completes it."
)]
fn composite_channel(value: u8, alpha: u8) -> u8 {
    let alpha_wide = u16::from(alpha);
    let numerator = u16::from(value) * alpha_wide + 255 * (255 - alpha_wide) + 127;
    u8::try_from(numerator / 255).unwrap_or(255)
}

/// Reverse the order of the pixels in `samples`, each pixel's own
/// samples kept in theirs.
const fn reverse_pixels(samples: &mut [u8], layout: Layout) {
    match layout {
        Layout::Gray8 => samples.reverse(),
        Layout::GrayA8 => samples.as_chunks_mut::<2>().0.reverse(),
        Layout::Rgb8 => samples.as_chunks_mut::<3>().0.reverse(),
        Layout::Rgba8 => samples.as_chunks_mut::<4>().0.reverse(),
    }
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
    /// A raster over samples that are already laid out.
    ///
    /// Nothing is checked: `data` is the caller's promise of
    /// `width * height` pixels of `layout`, row-major and tightly packed.
    #[must_use]
    #[inline]
    pub const fn new(width: u32, height: u32, layout: Layout, data: Vec<u8>) -> Self {
        Self {
            width,
            height,
            layout,
            data,
        }
    }

    /// Width in pixels.
    #[must_use]
    #[inline]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    #[inline]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// What the samples of one pixel are.
    #[must_use]
    #[inline]
    pub const fn layout(&self) -> Layout {
        self.layout
    }

    /// The raw row-major sample buffer.
    #[must_use]
    #[inline]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Allocate a zeroed raster with the same pixel layout.
    ///
    /// # Errors
    ///
    /// Fails when `width * height * channels` overflows `usize` — the
    /// per-decode allocation ceilings upstream make this unreachable in
    /// practice, but the arithmetic stays checked.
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
    pub fn zeroed_like(&self, width: u32, height: u32) -> Result<Self, RasterError> {
        let pixels = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(self.layout.channels()))
            .ok_or_else(|| RasterError("allocation size overflow".to_owned()))?;
        Ok(Self::new(width, height, self.layout, vec![0; pixels]))
    }

    /// Copy `rect` of `src` into this raster at (`dst_x`, `dst_y`).
    /// Layouts must match.
    ///
    /// # Errors
    ///
    /// Fails when the rectangles fall outside either raster or the pixel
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
        if src_x.checked_add(width).is_none_or(|edge| edge > src.width)
            || src_y
                .checked_add(height)
                .is_none_or(|edge| edge > src.height)
            || dst_x
                .checked_add(width)
                .is_none_or(|edge| edge > self.width)
            || dst_y
                .checked_add(height)
                .is_none_or(|edge| edge > self.height)
        {
            return Err(RasterError("blit rectangle out of bounds".to_owned()));
        }
        let bpp = self.layout.channels();
        let src_stride = src.width as usize * bpp;
        let dst_stride = self.width as usize * bpp;
        let row_bytes = width as usize * bpp;
        for row in 0..height as usize {
            let src_off = (src_y as usize + row) * src_stride + src_x as usize * bpp;
            let dst_off = (dst_y as usize + row) * dst_stride + dst_x as usize * bpp;
            self.data[dst_off..dst_off + row_bytes]
                .copy_from_slice(&src.data[src_off..src_off + row_bytes]);
        }
        Ok(())
    }

    /// Mirror on the vertical axis (left↔right), in place.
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
    pub fn mirror(&mut self) {
        let row_bytes = self.width as usize * self.layout.channels();
        for row in self.data.chunks_exact_mut(row_bytes) {
            reverse_pixels(row, self.layout);
        }
    }

    /// Rotate clockwise by the given number of quarter turns (0–3).
    #[must_use]
    #[inline]
    #[expect(
        clippy::integer_division_remainder_used,
        reason = "`quarters % 4` normalises a turn count; the operand is \
                  unsigned, so the sign question this lint guards cannot \
                  arise."
    )]
    pub fn rotate_quarters(self, quarters: u8) -> Self {
        match quarters % 4 {
            1 => self.rotated_90(),
            2 => {
                let mut out = self;
                out.rotate_180();
                out
            }
            3 => {
                let mut out = self.rotated_90();
                out.rotate_180();
                out
            }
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
        let src_w = self.width as usize;
        let src_h = self.height as usize;
        let bpp = self.layout.channels();
        let mut dst = vec![0_u8; self.data.len()];
        // (x, y) → (dst_x, dst_y) = (src_h - 1 - y, x); dst is src_h wide.
        for y in 0..src_h {
            for x in 0..src_w {
                let from = (y * src_w + x) * bpp;
                let to = (x * src_h + (src_h - 1 - y)) * bpp;
                dst[to..to + bpp].copy_from_slice(&self.data[from..from + bpp]);
            }
        }
        Self::new(self.height, self.width, self.layout, dst)
    }

    /// Turn this raster a half turn, in place.
    ///
    /// A half turn preserves the dimensions, so it is a pixel reversal
    /// and needs no second buffer.
    const fn rotate_180(&mut self) {
        reverse_pixels(self.data.as_mut_slice(), self.layout);
    }

    /// Convert to grayscale (BT.601 luma), a no-op for gray input.
    #[must_use]
    #[inline]
    pub fn into_gray(self) -> Self {
        match self.layout {
            Layout::Gray8 | Layout::GrayA8 => self,
            Layout::Rgb8 => {
                let (pixels, _) = self.data.as_chunks::<3>();
                let gray = pixels
                    .iter()
                    .map(|&[red, green, blue]| luma_of(red, green, blue))
                    .collect();
                Self::new(self.width, self.height, Layout::Gray8, gray)
            }
            Layout::Rgba8 => {
                let (pixels, _) = self.data.as_chunks::<4>();
                let gray = pixels
                    .iter()
                    .flat_map(|&[red, green, blue, alpha]| [luma_of(red, green, blue), alpha])
                    .collect();
                Self::new(self.width, self.height, Layout::GrayA8, gray)
            }
        }
    }

    /// Convert to bitonal: grayscale, then a 50% threshold to pure
    /// black/white.
    #[must_use]
    #[inline]
    pub fn into_bitonal(self) -> Self {
        let mut gray = self.into_gray();
        // Gray comes first in both gray layouts; an alpha after it is kept.
        for px in gray.data.chunks_exact_mut(gray.layout.channels()) {
            px[0] = if px[0] >= 128 { 255 } else { 0 };
        }
        gray
    }

    /// Rotate clockwise by an arbitrary angle. The canvas grows to hold
    /// the rotated bounds; uncovered corners are transparent (the spec's
    /// recommendation) — hence the alpha output. Bilinear sampling.
    #[must_use]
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
    pub fn rotate_arbitrary(self, degrees: f64) -> Self {
        let theta = degrees.to_radians();
        let (sin, cos) = theta.sin_cos();
        let src_w = f64::from(self.width);
        let src_h = f64::from(self.height);
        let out_w = src_h.mul_add(sin.abs(), src_w * cos.abs()).ceil().max(1.0);
        let out_h = src_h.mul_add(cos.abs(), src_w * sin.abs()).ceil().max(1.0);
        let canvas_w = out_w.to_u32().unwrap_or(u32::MAX);
        let canvas_h = out_h.to_u32().unwrap_or(u32::MAX);
        let out_layout = match self.layout {
            Layout::Gray8 | Layout::GrayA8 => Layout::GrayA8,
            Layout::Rgb8 | Layout::Rgba8 => Layout::Rgba8,
        };
        let src_channels = self.layout.channels();
        let out_channels = out_layout.channels();
        let mut out = vec![0_u8; canvas_w as usize * canvas_h as usize * out_channels];
        let source_center = (src_w / 2.0_f64, src_h / 2.0_f64);
        let canvas_center = (out_w / 2.0_f64, out_h / 2.0_f64);
        let columns = self.width as usize;
        let rows = self.height as usize;
        for oy in 0..canvas_h {
            for ox in 0..canvas_w {
                // Inverse map: rotate the output pixel back by -θ around
                // the canvas center.
                let dx = f64::from(ox) + 0.5_f64 - canvas_center.0;
                let dy = f64::from(oy) + 0.5_f64 - canvas_center.1;
                let sx = dy.mul_add(sin, dx * cos) + source_center.0 - 0.5_f64;
                let sy = dy.mul_add(cos, -(dx * sin)) + source_center.1 - 0.5_f64;
                if sx < -0.5_f64 || sy < -0.5_f64 || sx > src_w - 0.5_f64 || sy > src_h - 0.5_f64 {
                    continue; // stays transparent
                }
                let x_floor = sx.floor().max(0.0);
                let y_floor = sy.floor().max(0.0);
                let fx = (sx - x_floor).clamp(0.0, 1.0);
                let fy = (sy - y_floor).clamp(0.0, 1.0);
                let x0 = x_floor.to_usize().unwrap_or(0).min(columns - 1);
                let y0 = y_floor.to_usize().unwrap_or(0).min(rows - 1);
                let x1 = (x0 + 1).min(columns - 1);
                let y1 = (y0 + 1).min(rows - 1);
                let out_off = (oy as usize * canvas_w as usize + ox as usize) * out_channels;
                for channel in 0..src_channels.min(out_channels - 1) {
                    let sample = |x: usize, y: usize| {
                        f64::from(self.data[(y * columns + x) * src_channels + channel])
                    };
                    let value = (sample(x1, y1) * fx).mul_add(
                        fy,
                        (sample(x0, y1) * (1.0 - fx)).mul_add(
                            fy,
                            (sample(x1, y0) * fx)
                                .mul_add(1.0 - fy, sample(x0, y0) * (1.0 - fx) * (1.0 - fy)),
                        ),
                    );
                    out[out_off + channel] = value.round().clamp(0.0, 255.0).to_u8().unwrap_or(255);
                }
                out[out_off + out_channels - 1] = 255; // opaque interior
            }
        }
        Self::new(canvas_w, canvas_h, out_layout, out)
    }

    /// Flatten alpha over a white background, producing an opaque raster.
    /// No-op for already-opaque rasters.
    #[must_use]
    #[inline]
    pub fn flatten_over_white(self) -> Self {
        match self.layout {
            Layout::Gray8 | Layout::Rgb8 => self,
            Layout::GrayA8 => {
                let (pixels, _) = self.data.as_chunks::<2>();
                let flat = pixels
                    .iter()
                    .map(|&[gray, alpha]| composite_channel(gray, alpha))
                    .collect();
                Self::new(self.width, self.height, Layout::Gray8, flat)
            }
            Layout::Rgba8 => {
                let (pixels, _) = self.data.as_chunks::<4>();
                let flat = pixels
                    .iter()
                    .flat_map(|&[red, green, blue, alpha]| {
                        [red, green, blue].map(|value| composite_channel(value, alpha))
                    })
                    .collect();
                Self::new(self.width, self.height, Layout::Rgb8, flat)
            }
        }
    }
}

#[cfg(test)]
mod tests;
