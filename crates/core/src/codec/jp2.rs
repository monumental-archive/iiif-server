// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! JP2 / HTJ2K masters via the pure-Rust `j2k` crate — the capability no
//! `OpenJPEG`-based incumbent has, validated bit-exact against `OpenJPEG` by
//! SPIKE 2.

use core::{fmt, iter, num::NonZeroU32};

use j2k::{
    CodecError as _, CpuDecodeParallelism, J2kDecoder, J2kError, J2kReferenceGrid, J2kScratchPool,
    J2kView, PixelFormat, Rect,
};

use super::{CodecError, Ladder, LevelInfo, Master, Scale, outside_the_matrix};
use crate::{
    eval::CropRect,
    image::{Layout, Raster, pixel_count},
    info::ImageDescription,
};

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
    /// How the image's columns and its rows lie on the reference grid.
    sides: (Side, Side),
    /// The width and height of a tile, in the image's pixels.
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
            .field("sides", &self.sides)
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
        let samplings: Vec<(u8, u8)> = view
            .support_info()
            .into_iter()
            .flat_map(|support| &support.components)
            .map(|component| (component.x_rsiz, component.y_rsiz))
            .collect();
        let mut decoder = J2kDecoder::from_view(view).map_err(|err| refusal(&err, "parse"))?;
        let info = decoder.info().clone();
        let grid = decoder.reference_grid();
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
        decoder
            .region_decode_plan(output.0, Rect::full(grid.image_size), 0)
            .map_err(|err| refusal(&err, "plan"))?;
        let (columns, rows) = sides_of(&grid);
        let ((left, width), (top, height)) = (columns.samples(), rows.samples());
        let ladder = if mapped.is_some() {
            // A reduced level averages the palette's indices, which are not
            // colours.
            ladder_of((left, top), (width, height), 1)
        } else {
            ladder_of((left, top), (width, height), info.resolution_levels)
        };
        // `j2k` 0.15.0 leaves a component at zero in the pixels before its
        // first sample, which are there when it is subsampled more than
        // another and the image's corner is off its samples: a wrong colour.
        let starts_late = iter::once(&ladder.base)
            .chain(&ladder.reduced)
            .filter_map(LevelInfo::factor)
            .any(|factor| {
                samplings.iter().any(|&(across, down)| {
                    columns.starts_before(across, factor) || rows.starts_before(down, factor)
                })
            });
        if starts_late {
            return Err(outside_the_matrix(
                "a JP2 whose first pixels come before a subsampled component's first sample",
            ));
        }
        let (tile_width, tile_height) = grid.tile_size;
        Ok(Self {
            bytes,
            ladder,
            output,
            has_palette: mapped.is_some(),
            sides: (columns, rows),
            tile: (
                Scale::one_to(columns.sampling).up(tile_width),
                Scale::one_to(rows.sampling).up(tile_height),
            ),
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

/// The ladder of an image of this `size`, its first pixel at `origin`, whose
/// codestream has so many `resolution_levels`, the full image among them.
///
/// Level `k` is the image's grid halved `k` times (ITU-T T.800, B.5). The
/// codestream may declare 33 levels whatever its size (Table A.15): the last
/// here is 31, whose factor a `u32` holds.
fn ladder_of(origin: (u32, u32), size: (u32, u32), resolution_levels: u8) -> Ladder {
    let halvings = 1..u32::from(resolution_levels).min(32);
    let factors = halvings.filter_map(|level| NonZeroU32::new(1 << level));
    Ladder::on_grid(origin, size, factors)
}

/// One side of the image area on the reference grid (ITU-T T.800, B.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Side {
    /// The area's first grid point.
    start: u32,
    /// The grid point past its last.
    end: u32,
    /// The grid points from one of the image's pixels to the next. The first
    /// pixel is at the grid's origin, inside the area or not.
    sampling: NonZeroU32,
}

impl Side {
    /// The image's first pixel, counted from the grid's origin, and how many
    /// there are.
    fn samples(self) -> (u32, u32) {
        let pixels = Scale::one_to(self.sampling);
        let first = pixels.up(self.start);
        (first, pixels.up(self.end).saturating_sub(first))
    }

    /// Whether the first pixel of the level reduced by `factor` comes before
    /// the first sample there of a component of this `sampling`.
    fn starts_before(self, sampling: u8, factor: NonZeroU32) -> bool {
        let first = |points: NonZeroU32| {
            let step = points.saturating_mul(factor);
            Scale::one_to(step)
                .up(self.start)
                .saturating_mul(step.get())
        };
        first(self.sampling) < first(points_of(sampling))
    }

    /// The grid points, counted from the area's first, that hold the `length`
    /// pixels from `first` of the level reduced by `factor`, and no others:
    /// their start and their number.
    fn points(self, factor: NonZeroU32, (first, length): (u32, u32)) -> (u32, u32) {
        let step = self.sampling.saturating_mul(factor);
        let outside = Scale::one_to(step).up(self.start);
        let point = |pixel: u32| {
            outside
                .saturating_add(pixel)
                .saturating_mul(step.get())
                .min(self.end)
                .saturating_sub(self.start)
        };
        let start = point(first);
        let end = point(first.saturating_add(length));
        (start, end.saturating_sub(start))
    }
}

/// A component's `sampling` as a number of grid points, which the standard
/// has at one or more (ITU-T T.800, Table A.11).
fn points_of(sampling: u8) -> NonZeroU32 {
    NonZeroU32::new(sampling.into()).unwrap_or(NonZeroU32::MIN)
}

/// How the columns and the rows of the image the decoder writes lie on its
/// `grid`.
fn sides_of(grid: &J2kReferenceGrid) -> (Side, Side) {
    let side = |start: u32, length: u32, sampling: u8| Side {
        start,
        end: start.saturating_add(length),
        sampling: points_of(sampling),
    };
    let ((left, top), (width, height)) = (grid.image_origin, grid.image_size);
    let (across, down) = grid.output_sampling;
    (side(left, width, across), side(top, height, down))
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
        let (level, region) = self.ladder.choose(crop, output);
        // No ladder reaches past level 31.
        let halvings = u8::try_from(level).unwrap_or(u8::MAX);
        let (fmt, layout) = self.output;
        // The decoder takes a region of the area on the grid, and refuses one
        // that holds no pixel of the level: it is asked for the points of the
        // pixels the ladder chose, and writes those.
        let factor = self
            .ladder
            .level(level)
            .and_then(|chosen| LevelInfo::factor(&chosen))
            .unwrap_or(NonZeroU32::MIN);
        let (columns, rows) = self.sides;
        let (left, width) = columns.points(factor, (region.x, region.width));
        let (top, height) = rows.points(factor, (region.y, region.height));
        let roi = Rect {
            x: left,
            y: top,
            w: width,
            h: height,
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
