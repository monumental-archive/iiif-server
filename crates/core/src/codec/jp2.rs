// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! JP2 / HTJ2K masters via the pure-Rust `j2k` crate — the capability no
//! `OpenJPEG`-based incumbent has, validated bit-exact against `OpenJPEG` by
//! SPIKE 2.

use core::{fmt, num::NonZeroU32};

use j2k::{CpuDecodeParallelism, J2kDecoder, J2kScratchPool, PixelFormat, Rect};

use super::{CodecError, Master, covering};
use crate::{
    eval::CropRect,
    image::{Layout, Raster, pixel_count},
    info::{ImageDescription, SizeEntry, TileSet},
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
    /// Full image width in pixels, from the codestream header.
    width: u32,
    /// Full image height in pixels, from the codestream header.
    height: u32,
    /// Component count: 1 for gray, 3 for colour.
    components: u16,
    /// Resolution levels the codestream carries, which bounds how far a
    /// power-of-two downscale can be served by decoding less.
    resolution_levels: u8,
    /// Tile dimensions, or the image dimensions when untiled.
    tile: (u32, u32),
    /// Live pool-pressure hint; see `Master::set_internal_parallelism`.
    internal_parallelism: bool,
}

impl fmt::Debug for Jp2Master {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Jp2Master")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("components", &self.components)
            .field("resolution_levels", &self.resolution_levels)
            .field("tile", &self.tile)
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
        let components = info.components;
        if !matches!(components, 1 | 3) {
            return Err(CodecError::Unsupported(format!(
                "{components}-component JP2 is not yet in the supported matrix"
            )));
        }
        let resolution_levels = info.resolution_levels.max(1);
        let tile = info
            .tile_layout
            .as_ref()
            .map_or((DEFAULT_TILE, DEFAULT_TILE), |tile| {
                (tile.tile_width, tile.tile_height)
            });
        Ok(Self {
            bytes,
            width,
            height,
            components,
            resolution_levels,
            tile,
            internal_parallelism: false,
        })
    }

    /// The decoder's output format for this master, and the raster layout
    /// it fills: gray for a single-component codestream, RGB for anything
    /// else.
    const fn output(&self) -> (PixelFormat, Layout) {
        if self.components == 1 {
            (PixelFormat::Gray8, Layout::Gray8)
        } else {
            (PixelFormat::Rgb8, Layout::Rgb8)
        }
    }

    /// The deepest cheap downscale, as a resolution-halving count:
    /// bounded only by the codestream's own resolution ladder. The old
    /// 1/8 ceiling came from the shared `Downscale` enum (a DCT-geometry
    /// limit foreign to wavelets); `decode_region_scaled_pow2_into` walks
    /// the whole ladder, so a 165 MP master rendered at 512 px decodes at
    /// 1/16–1/32 instead of decoding 1/8 and resampling.
    fn levels_for(&self, needed: f64) -> u8 {
        (1..self.resolution_levels)
            .take_while(|&level| f64::from(reduction(level).get()) <= needed)
            .last()
            .unwrap_or(0)
    }
}

/// What `level` halvings divide a side by.
fn reduction(level: u8) -> NonZeroU32 {
    const HALVING: NonZeroU32 = NonZeroU32::MIN.saturating_add(1);
    HALVING.saturating_pow(u32::from(level).min(31))
}

impl Master for Jp2Master {
    #[inline]
    fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    #[inline]
    fn describe(&self) -> ImageDescription {
        // scaleFactors mirror the codestream's real resolution ladder.
        let scale_factors: Vec<u32> = (0..self.resolution_levels)
            .map(|level| 1_u32 << level)
            .collect();
        let mut sizes: Vec<SizeEntry> = scale_factors
            .iter()
            .map(|factor| SizeEntry {
                width: self.width.div_ceil(*factor),
                height: self.height.div_ceil(*factor),
            })
            .collect();
        sizes.reverse();
        ImageDescription {
            width: self.width,
            height: self.height,
            tiles: vec![TileSet {
                width: self.tile.0,
                height: if self.tile.1 == self.tile.0 {
                    None
                } else {
                    Some(self.tile.1)
                },
                scale_factors,
            }],
            sizes,
        }
    }

    #[inline]
    fn set_internal_parallelism(&mut self, allow: bool) {
        self.internal_parallelism = allow;
    }

    #[inline]
    fn advisories(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if self.resolution_levels <= 1 && pixel_count(self.width, self.height) > 4_000_000 {
            notes.push(
                "large JP2 with a single resolution level: zoomed-out requests decode the \
                full image. Re-encode with resolution levels, e.g.: opj_compress -n 6"
                    .to_owned(),
            );
        }
        notes
    }

    #[inline]
    fn decode_crop(&mut self, crop: CropRect, needed: f64) -> Result<Raster, CodecError> {
        let mut decoder = J2kDecoder::new(&self.bytes)
            .map_err(|err| CodecError::Corrupt(format!("JP2 parse: {err}")))?;
        // Pool pressure decides: an idle pool wants the codec's internal
        // parallelism (1.7× lower latency), a saturated one does not
        // (oversubscription costs ~16% throughput). See
        // `Master::set_internal_parallelism`.
        decoder.set_cpu_decode_parallelism(if self.internal_parallelism {
            CpuDecodeParallelism::Auto
        } else {
            CpuDecodeParallelism::Serial
        });
        let levels = self.levels_for(needed);
        let factor = reduction(levels);
        let (fmt, layout) = self.output();
        let roi = Rect {
            x: crop.x,
            y: crop.y,
            w: crop.width,
            h: crop.height,
        };
        // `decode_region_scaled_pow2_into` sizes its output this way, but
        // only reports it after decoding: the buffer needs it first.
        let columns = covering(crop.x, crop.width, factor);
        let rows = covering(crop.y, crop.height, factor);
        let mut out = Raster::zeroed(
            columns.end.saturating_sub(columns.start),
            rows.end.saturating_sub(rows.start),
            layout,
        )?;
        let stride = layout.run_len(out.width());
        let mut pool = J2kScratchPool::new();
        decoder
            .decode_region_scaled_pow2_into(&mut pool, out.data_mut(), stride, fmt, roi, levels)
            .map_err(|err| CodecError::Corrupt(format!("JP2 decode: {err}")))?;
        Ok(out)
    }
}
