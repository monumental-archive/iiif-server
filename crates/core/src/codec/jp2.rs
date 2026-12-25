// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! JP2 / HTJ2K masters via the pure-Rust `j2k` crate — the capability no
//! `OpenJPEG`-based incumbent has, validated bit-exact against `OpenJPEG` by
//! SPIKE 2.

use core::{fmt, num::NonZeroU32};

use j2k::{CpuDecodeParallelism, J2kDecoder, J2kScratchPool, PixelFormat, Rect};

use super::{CodecError, Ladder, Master};
use crate::{
    eval::CropRect,
    image::{Layout, Raster, pixel_count},
    info::ImageDescription,
};

/// Default tile size advertised for untiled codestreams: reduced-
/// resolution decode makes any aligned request natively cheap, so the
/// advertised grid is a viewer hint, not a constraint.
const DEFAULT_TILE: u32 = 1024;

/// An opened JP2/HTJ2K master.
///
/// Owns the compressed bytes; decoders borrow them per request (parse state is
/// cheap relative to pixel work, and a fresh decoder per decode keeps the type
/// `Send` for the worker pool).
#[expect(
    clippy::module_name_repetitions,
    reason = "`jp2::Master` and `simple::Master` would SHADOW `codec::Master`, \
          the trait they implement, in any scope importing both. The \
          prefix is what keeps the implementation distinguishable from \
          the interface."
)]
pub struct Jp2Master {
    /// The whole compressed codestream. The `Debug` impl below skips it
    /// deliberately — it is megabytes.
    bytes: Vec<u8>,
    /// The codestream's resolution levels, each numbered by how many times
    /// it halves the full image.
    ladder: Ladder,
    /// The decoder's output format, and the raster layout it fills: gray
    /// for a single-component codestream, RGB for a three-component one.
    output: (PixelFormat, Layout),
    /// Tile dimensions, or [`DEFAULT_TILE`] squared when untiled.
    tile: (u32, u32),
    /// How far one decode may spread over the cores; follows live pool
    /// pressure, see `Master::set_internal_parallelism`.
    parallelism: CpuDecodeParallelism,
}

impl fmt::Debug for Jp2Master {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Jp2Master")
            .field("ladder", &self.ladder)
            .field("output", &self.output)
            .field("tile", &self.tile)
            .field("parallelism", &self.parallelism)
            .finish_non_exhaustive()
    }
}

impl Jp2Master {
    /// Parse the header and survey the codestream structure.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the stream does not parse;
    /// [`CodecError::Unsupported`] for component layouts outside the
    /// current matrix.
    #[inline]
    pub fn new(bytes: Vec<u8>) -> Result<Self, CodecError> {
        let decoder = J2kDecoder::new(&bytes)
            .map_err(|err| CodecError::Corrupt(format!("JP2 parse: {err}")))?;
        let info = decoder.info();
        let (width, height) = info.dimensions;
        let output = match info.components {
            1 => (PixelFormat::Gray8, Layout::Gray8),
            3 => (PixelFormat::Rgb8, Layout::Rgb8),
            components => {
                return Err(CodecError::Unsupported(format!(
                    "{components}-component JP2 is not yet in the supported matrix"
                )));
            }
        };
        let ladder = ladder_of(width, height, info.resolution_levels);
        let tile = info
            .tile_layout
            .as_ref()
            .map_or((DEFAULT_TILE, DEFAULT_TILE), |tile| {
                (tile.tile_width, tile.tile_height)
            });
        Ok(Self {
            bytes,
            ladder,
            output,
            tile,
            parallelism: CpuDecodeParallelism::Serial,
        })
    }
}

/// The ladder of a codestream `width` × `height` with so many
/// `resolution_levels`, the full image among them.
///
/// Level `k` is the image halved `k` times. The codestream may declare 33
/// levels whatever its size (ITU-T T.800, Table A.15): the ladder ends at
/// the first that is one pixel by one, or at 31, the last whose factor a
/// `u32` holds.
fn ladder_of(width: u32, height: u32, resolution_levels: u8) -> Ladder {
    let halvings = 1..u32::from(resolution_levels).min(32);
    let factors = halvings
        .filter_map(|level| NonZeroU32::new(1 << level))
        // While the level before is longer than one pixel.
        .take_while(|factor| factor.get().div_ceil(2) < width.max(height));
    Ladder::new(width, height, factors)
}

impl Master for Jp2Master {
    #[inline]
    fn dimensions(&self) -> (u32, u32) {
        (self.ladder.base.width, self.ladder.base.height)
    }

    #[inline]
    fn describe(&self) -> ImageDescription {
        self.ladder.describe(Some(self.tile))
    }

    #[inline]
    fn set_internal_parallelism(&mut self, allow: bool) {
        // An idle pool wants the codec's internal parallelism (1.7× lower
        // latency), a saturated one does not (oversubscription costs ~16%
        // throughput).
        self.parallelism = if allow {
            CpuDecodeParallelism::Auto
        } else {
            CpuDecodeParallelism::Serial
        };
    }

    #[inline]
    fn advisories(&self) -> Vec<String> {
        let mut notes = Vec::new();
        let (width, height) = self.dimensions();
        if self.ladder.reduced.is_empty() && pixel_count(width, height) > 4_000_000 {
            notes.push(
                "large JP2 with a single resolution level: zoomed-out requests decode the \
                full image. Re-encode with resolution levels, e.g.: opj_compress -n 6"
                    .to_owned(),
            );
        }
        notes
    }

    #[inline]
    fn decode_crop(&mut self, crop: CropRect, output: (u32, u32)) -> Result<Raster, CodecError> {
        let mut decoder = J2kDecoder::new(&self.bytes)
            .map_err(|err| CodecError::Corrupt(format!("JP2 parse: {err}")))?;
        decoder.set_cpu_decode_parallelism(self.parallelism);
        // `decode_region_scaled_pow2_into` sizes its output as the ladder
        // maps the crop, but only reports it after decoding: the buffer
        // needs it first.
        let (level, region) = self.ladder.choose(crop, output);
        // No ladder reaches past level 31.
        let halvings = u8::try_from(level).unwrap_or(u8::MAX);
        let (fmt, layout) = self.output;
        let roi = Rect {
            x: crop.x,
            y: crop.y,
            w: crop.width,
            h: crop.height,
        };
        let mut out = Raster::zeroed(region.width, region.height, layout)?;
        let stride = layout.run_len(out.width());
        let mut pool = J2kScratchPool::new();
        decoder
            .decode_region_scaled_pow2_into(&mut pool, out.data_mut(), stride, fmt, roi, halvings)
            .map_err(|err| CodecError::Corrupt(format!("JP2 decode: {err}")))?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
