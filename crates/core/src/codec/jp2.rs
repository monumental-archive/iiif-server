// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! JP2 / HTJ2K masters via the pure-Rust `j2k` crate — the capability no
//! `OpenJPEG`-based incumbent has, validated bit-exact against `OpenJPEG` by
//! SPIKE 2.

use core::{fmt, num::NonZeroU32};

use j2k::{
    CodecError as _, CpuDecodeParallelism, J2kDecoder, J2kError, J2kReferenceGrid, J2kScratchPool,
    J2kView, PixelFormat, Rect,
};

use super::{
    Advice, CodecError, Commands, Ladder, LevelInfo, Master, Remedy, Scale, outside_the_matrix,
};
use crate::{
    eval::CropRect,
    image::{Layout, Raster, pixel_count},
    info::ImageDescription,
};

/// The name a command reads a JP2 by.
const INPUT: &str = "in.jp2";

/// What converts a master whose components differ in size, which libvips
/// does not read.
fn through_a_ppm() -> Remedy {
    let decompressed = "plain.ppm";
    let decompress = format!("opj_decompress -i {INPUT} -o {decompressed}");
    Remedy::commands(Commands::pyramid(INPUT, vec![decompress], decompressed))
}

/// What gives a master resolution levels, and keeps its format and its
/// pixels. `opj_compress` reads no JP2.
fn with_levels() -> Remedy {
    let output = "out.jp2";
    Remedy::commands(Commands::new(
        INPUT,
        vec![format!("opj_decompress -i {INPUT} -o plain.tif")],
        format!("opj_compress -i plain.tif -o {output} -n 6"),
        output,
    ))
}

/// Why a master is served from its full size alone, though its codestream
/// may hold reduced levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FullSizeOnly {
    /// Its colours are a palette's. A reduced level averages the palette's
    /// indices, which are not colours.
    Palette,
    /// Its half level has pixels before a component's first sample, which
    /// the decoder gets wrong.
    LateSamples,
}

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
    /// many times it halves the full image: the codestream's, as far as the
    /// decoder reads them right.
    ladder: Ladder,
    /// The decoder's output format, and the raster layout it fills: gray
    /// for a file of one channel, RGB for one of three.
    output: (PixelFormat, Layout),
    /// Why it has no reduced level, where the codestream is not the reason.
    full_size_only: Option<FullSizeOnly>,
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
            .field("full_size_only", &self.full_size_only)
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
    /// gray nor RGB, or of a kind the decoder does not read, or reads wrong.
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
        let samplings: Option<Vec<(u8, u8)>> = view.support_info().map(|support| {
            let components = support.components.iter();
            components.map(|each| (each.x_rsiz, each.y_rsiz)).collect()
        });
        let mut decoder = J2kDecoder::from_view(view).map_err(|err| refusal(&err, "parse"))?;
        let info = decoder.info().clone();
        let grid = decoder.reference_grid();
        let channels = mapped.unwrap_or_else(|| info.components.into());
        let output = match channels {
            1 => (PixelFormat::Gray8, Layout::Gray8),
            3 => (PixelFormat::Rgb8, Layout::Rgb8),
            _ => {
                return Err(outside_the_matrix(
                    format_args!("a JP2 of {channels} channels, not gray or RGB"),
                    INPUT,
                ));
            }
        };
        // The channels may be another colour's than their number says.
        decoder
            .region_decode_plan(output.0, Rect::full(grid.image_size), 0)
            .map_err(|err| refusal(&err, "plan"))?;
        let (columns, rows) = sides_of(&grid);
        // The decoder reads some headers that its inspection does not, and
        // then nothing says how the components are sampled. At the grid's
        // origin every component has a sample.
        if samplings.is_none() && grid.image_origin != (0, 0) {
            return Err(CodecError::corrupt(
                "JP2 parse: a header segment is not as long as it says, so where the \
                components of an image off its grid's origin lie is not known",
            ));
        }
        // `j2k` 0.15.0 leaves a component at zero in the pixels before its
        // first sample, which are there when it is subsampled more than
        // another and the image's corner is off its samples: a wrong colour.
        let is_read_right = |factor: NonZeroU32| {
            samplings.iter().flatten().all(|&(across, down)| {
                !columns.starts_before(across, factor) && !rows.starts_before(down, factor)
            })
        };
        if !is_read_right(NonZeroU32::MIN) {
            return Err(CodecError::Unsupported {
                what: "a JP2 whose first row or column comes before a subsampled component's \
                    first sample (opj_decompress is not exact along that row and column either)"
                    .to_owned(),
                remedy: through_a_ppm(),
            });
        }
        let mut factors = halvings(info.resolution_levels).peekable();
        let full_size_only = if mapped.is_some() {
            Some(FullSizeOnly::Palette)
        } else {
            factors
                .peek()
                .filter(|&&half| !is_read_right(half))
                .map(|_| FullSizeOnly::LateSamples)
        };
        let ((left, width), (top, height)) = (columns.samples(), rows.samples());
        // A later level may be read right again: the ladder has no gaps.
        let levels =
            factors.take_while(|&factor| full_size_only.is_none() && is_read_right(factor));
        let ladder = Ladder::on_grid((left, top), (width, height), levels);
        let (tile_width, tile_height) = grid.tile_size;
        Ok(Self {
            bytes,
            ladder,
            output,
            full_size_only,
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
        outside_the_matrix(format_args!("a JP2 that is not read: {err}"), INPUT)
    } else {
        CodecError::corrupt(format!("JP2 {step}: {err}"))
    }
}

/// The factors of the reduced levels of a codestream with so many
/// `resolution_levels`, the full image among them.
///
/// Level `k` is the image's grid halved `k` times (ITU-T T.800, B.5). The
/// codestream may declare 33 levels whatever its size (Table A.15): the last
/// here is 31, whose factor a `u32` holds.
fn halvings(resolution_levels: u8) -> impl Iterator<Item = NonZeroU32> {
    (1..u32::from(resolution_levels).min(32)).filter_map(|level| NonZeroU32::new(1 << level))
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
    fn advisories(&self) -> Vec<Advice> {
        let (width, height) = self.dimensions();
        if !self.ladder.reduced.is_empty() || pixel_count(width, height) <= 4_000_000 {
            return Vec::new();
        }
        // More resolution levels would be no use to the first two.
        let (which, remedy) = match self.full_size_only {
            Some(FullSizeOnly::Palette) => (
                "with a palette",
                Remedy::commands(Commands::pyramid(INPUT, Vec::new(), INPUT)),
            ),
            Some(FullSizeOnly::LateSamples) => {
                ("whose reduced levels are not read right", through_a_ppm())
            }
            None => ("with a single resolution level", with_levels()),
        };
        vec![Advice {
            what: format!("large JP2 {which}: zoomed-out requests decode the full image"),
            remedy,
        }]
    }

    #[inline]
    fn decode_crop(&mut self, crop: CropRect, output: (u32, u32)) -> Result<Raster, CodecError> {
        let mut decoder = J2kDecoder::new(&self.bytes)
            .map_err(|err| CodecError::corrupt(format!("JP2 parse: {err}")))?;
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
            .map_err(|err| CodecError::corrupt(format!("JP2 decode: {err}")))?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
