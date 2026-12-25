// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! JP2 / HTJ2K masters via the pure-Rust `j2k` crate — the capability no
//! `OpenJPEG`-based incumbent has, validated bit-exact against `OpenJPEG` by
//! SPIKE 2.

use core::{fmt, num::NonZeroU32};

use j2k::{
    CodecError as _, CpuDecodeParallelism, J2kDecoder, J2kError, J2kScratchPool, J2kView,
    PixelFormat, Rect,
};

use super::{CodecError, Ladder, Master, outside_the_matrix};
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
    /// The resolution levels requests are served from, each numbered by how
    /// many times it halves the full image: the codestream's, or the full
    /// image alone for a master with a palette.
    ladder: Ladder,
    /// The decoder's output format, and the raster layout it fills: gray
    /// for a file of one channel, RGB for one of three.
    output: (PixelFormat, Layout),
    /// Whether its colours are a palette's.
    has_palette: bool,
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
            .field("has_palette", &self.has_palette)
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
    /// [`CodecError::Unsupported`] for a file outside the matrix: neither
    /// gray nor RGB, or of a kind the decoder does not read.
    #[inline]
    pub fn new(bytes: Vec<u8>) -> Result<Self, CodecError> {
        let view = J2kView::parse(&bytes).map_err(|err| refusal(&err, "parse"))?;
        // A palette's channels are what the component mapping makes of the
        // codestream's components (ISO/IEC 15444-1, I.5.3.5).
        let mapped = view
            .support_info()
            .and_then(|support| support.file_metadata.as_ref())
            .filter(|file| file.has_palette)
            .map(|file| file.component_mappings.len());
        let mut decoder = J2kDecoder::from_view(view).map_err(|err| refusal(&err, "parse"))?;
        let info = decoder.info().clone();
        let (width, height) = info.dimensions;
        let channels = mapped.unwrap_or_else(|| info.components.into());
        let output = match channels {
            1 => (PixelFormat::Gray8, Layout::Gray8),
            3 => (PixelFormat::Rgb8, Layout::Rgb8),
            _ => {
                return Err(outside_the_matrix(format_args!(
                    "a JP2 of {channels} channels, not gray or RGB"
                )));
            }
        };
        // The channels may be another colour's than their number says.
        let whole = Rect {
            x: 0,
            y: 0,
            w: width,
            h: height,
        };
        decoder
            .region_decode_plan(output.0, whole, 0)
            .map_err(|err| refusal(&err, "plan"))?;
        let ladder = if mapped.is_some() {
            // A reduced level averages the palette's indices, which are not
            // colours.
            Ladder::new(width, height, [])
        } else {
            ladder_of(width, height, info.resolution_levels)
        };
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
            has_palette: mapped.is_some(),
            tile,
            parallelism: CpuDecodeParallelism::Serial,
        })
    }
}

/// Why the decoder does not open a file, at this `step`: it is of a kind that
/// is not read, or it is malformed.
fn refusal(err: &J2kError, step: &str) -> CodecError {
    if err.is_unsupported() {
        outside_the_matrix(format_args!("a JP2 that is not read: {err}"))
    } else {
        CodecError::Corrupt(format!("JP2 {step}: {err}"))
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
        let (width, height) = self.dimensions();
        if !self.ladder.reduced.is_empty() || pixel_count(width, height) <= 4_000_000 {
            return Vec::new();
        }
        let advice = if self.has_palette {
            // More resolution levels would be no use to it.
            "large JP2 with a palette: zoomed-out requests decode the full image. Convert \
            with: vips tiffsave in.jp2 out.tif --tile --pyramid"
        } else {
            "large JP2 with a single resolution level: zoomed-out requests decode the \
            full image. Re-encode with resolution levels, e.g.: opj_compress -n 6"
        };
        vec![advice.to_owned()]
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
