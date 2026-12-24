// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Codec layer: turns master files into [`Raster`] regions, behind the
//! [`Master`] trait (the codec seam the design spec requires — Plan B for
//! any one format is a contained swap).
//!
//! Every decoder is pure Rust (the zero-C-parsing-untrusted-input
//! property). Decoders are synchronous; the async source seam bridges at
//! the call boundary (see `iiif-sources`).
//!
//! Formats: pyramidal/tiled TIFF (this file), JP2/HTJ2K ([`jp2`]), plain
//! JPEG and PNG ([`simple`]).

#![expect(
    clippy::pattern_type_mismatch,
    reason = "these matches use default binding modes on a `&self` receiver, \
          which is the edition-2021/2024 idiom. The fix does not \
          compile as written: `match *self` on these enums gives \
          `error[E0507]: cannot move out of `self` as enum variant `Io` \
          which is behind a shared reference`, because the payloads are \
          not `Copy`. What satisfies the lint is `ref` bindings — the \
          pre-2018 style default binding modes were introduced to \
          remove — so this is a case where conforming would move the \
          code backwards."
)]

pub mod jp2;
pub mod simple;

use core::{error::Error, fmt, iter, num::NonZeroU32, ops::Range};
use std::io::{Read, Seek, SeekFrom};

use num_traits::cast::ToPrimitive as _;
use tiff::{
    ColorType,
    decoder::ChunkType,
    decoder::{Decoder, DecodingResult},
};

use crate::{
    eval::CropRect,
    image::{CopyRect, Layout, Raster, RasterError, pixel_count},
    info::{ImageDescription, SizeEntry, TileSet},
};

/// Decompression-bomb ceiling for masters that must be decoded whole (plain
/// JPEG/PNG): 268 million pixels, i.e.
///
/// under a gigabyte of RGB. Region-decoded masters (pyramidal TIFF, tiled JP2)
/// are not bounded by this — they never materialize the full image.
///
/// Found by fuzzing: a 12-byte PNG header claiming 512×16777335 drove a
/// 25 GB allocation before any pixel arrived.
#[expect(
    clippy::decimal_literal_representation,
    reason = "clippy suggests 0x1000_0000. The doc comment two lines up \
              says \"268 million pixels\" and the fuzzing record says \
              512x16777335 — this constant is read against decimal pixel \
              counts, and hex would hide the one property a reader checks \
              it for. Being a round power of two is a coincidence of the \
              ceiling, not its meaning."
)]
pub const MAX_RESIDENT_PIXELS: u64 = 268_435_456;

/// Reject declared dimensions that would exceed [`MAX_RESIDENT_PIXELS`],
/// before anything is allocated.
///
/// # Errors
///
/// [`CodecError::LimitExceeded`] with the conversion advice.
#[inline]
pub fn guard_resident_pixels(width: u32, height: u32) -> Result<(), CodecError> {
    if pixel_count(width, height) > MAX_RESIDENT_PIXELS {
        return Err(CodecError::LimitExceeded(format!(
            "{width}×{height} exceeds the whole-decode ceiling of {MAX_RESIDENT_PIXELS} \
            pixels; masters this large must be pyramidal: vips tiffsave in out.tif \
            --tile --pyramid --compression jpeg"
        )));
    }
    Ok(())
}

/// A master image opened for serving: enough metadata for info.json and
/// the ability to decode any clipped full-resolution crop at (at least)
/// the detail an output scale needs.
pub trait Master: Send {
    /// Full-resolution dimensions.
    fn dimensions(&self) -> (u32, u32);

    /// The info.json ingredients derived from the master's actual
    /// structure.
    fn describe(&self) -> ImageDescription;

    /// Decode `crop` (full-resolution coordinates, already clipped by the
    /// evaluation layer) with enough detail for a downscale factor of
    /// `needed` (full-res pixels per output pixel, ≥ 1). The result may be
    /// larger than `crop`/`needed` implies — the pipeline resamples to the
    /// exact output size.
    ///
    /// # Errors
    ///
    /// Decode failures; see [`CodecError`].
    fn decode_crop(&mut self, crop: CropRect, needed: f64) -> Result<Raster, CodecError>;

    /// `check`-subcommand advice: serving-performance caveats this master
    /// carries, each with the one-line fix. Empty means "serves well".
    fn advisories(&self) -> Vec<String>;

    /// Whether this decode may use the codec's own internal thread
    /// parallelism. The caller sets it from live pool pressure: idle pool
    /// → allow (better single-request latency), saturated pool → deny
    /// (our workers already own every core; oversubscription costs
    /// throughput). Measured crossover on JP2 region decode, M1 Pro:
    /// idle 39 ms vs 66 ms serial; saturated 68 ops/s parallel vs 81 ops/s
    /// serial. A codec without an internal pool has nothing to set.
    fn set_internal_parallelism(&mut self, allow: bool);
}

/// Sniff the container format and open the right decoder.
///
/// TIFF stays streaming (ranged reads through the source seam); the
/// JPEG-2000/JPEG/PNG paths read the remaining bytes — the design spec's
/// acknowledged model for JP2 (`&[u8]` input; bounded chunk caching is the
/// object-store refinement at M4).
///
/// # Errors
///
/// [`CodecError::Unsupported`] with an actionable message for anything
/// outside the supported matrix.
#[inline]
pub fn open_master<R>(mut reader: R) -> Result<Box<dyn Master>, CodecError>
where
    R: Read + Seek + Send + 'static,
{
    let mut magic = Vec::with_capacity(12);
    Read::take(&mut reader, 12)
        .read_to_end(&mut magic)
        .map_err(|err| CodecError::Corrupt(format!("cannot read file header: {err}")))?;
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|err| CodecError::Corrupt(format!("cannot rewind: {err}")))?;
    if magic.starts_with(b"II*\0") || magic.starts_with(b"MM\0*") {
        return Ok(Box::new(TiffPyramid::open(reader)?));
    }
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|err| CodecError::Corrupt(format!("cannot read master: {err}")))?;
    if magic.get(4..12) == Some(b"jP  \r\n\x87\n".as_slice())
        || magic.starts_with(b"\xFF\x4F\xFF\x51")
    {
        return Ok(Box::new(jp2::Jp2Master::new(bytes)?));
    }
    if magic.starts_with(b"\xFF\xD8") {
        return Ok(Box::new(simple::SimpleMaster::from_jpeg(&bytes)?));
    }
    if magic.starts_with(b"\x89PNG") {
        return Ok(Box::new(simple::SimpleMaster::from_png(&bytes)?));
    }
    Err(CodecError::Unsupported(
        "unrecognized master format (supported: pyramidal TIFF, JP2/HTJ2K, JPEG, PNG)".to_owned(),
    ))
}

/// The blocks of `unit` pixels, counted from zero, that a run of `length`
/// pixels from `start` touches.
///
/// A tile is such a block, and so is one pixel of a level reduced by
/// `unit`: the origin rounds down and the far edge up, so the blocks cover
/// the run and never clip it.
#[expect(
    clippy::integer_division,
    reason = "`start / unit` IS which block the pixel falls in, and the \
              truncation is the answer."
)]
fn covering(start: u32, length: u32, unit: NonZeroU32) -> Range<u32> {
    start / unit..start.saturating_add(length).div_ceil(unit.get())
}

/// The far edge of a run of `length` pixels from `start`, or `None` when
/// the run is empty or passes `limit`.
fn edge_within(start: u32, length: u32, limit: u32) -> Option<u32> {
    start
        .checked_add(length)
        .filter(|&edge| edge > start && edge <= limit)
}

/// One resolution level of a pyramid, in its own pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct LevelInfo {
    /// IFD index inside the TIFF.
    pub ifd: usize,
    /// Level width in this level's own pixels.
    pub width: u32,
    /// Level height in this level's own pixels.
    pub height: u32,
    /// Tile width at this level.
    pub tile_width: u32,
    /// Tile height at this level.
    pub tile_height: u32,
    /// Full-resolution pixels per pixel at this level (1, 2, 4, …).
    pub scale_factor: u32,
}

/// Codec-layer failure.
#[derive(Debug)]
#[non_exhaustive]
#[expect(
    clippy::module_name_repetitions,
    reason = "the `<Module>Error` convention, and the alternative is worse here \
          rather than merely different: five modules each own an error \
          type, so renaming them all to `Error` would produce five types \
          of that name that cannot be imported into one scope without \
          aliases at every call site. The path already disambiguates; the \
          name is what appears in a caller's `match`."
)]
pub enum CodecError {
    /// The master is outside the supported matrix — one actionable
    /// message, never a wrong image.
    Unsupported(String),
    /// The master is malformed.
    Corrupt(String),
    /// The master is valid but serving it would exceed a deliberate
    /// resource ceiling — a refusal, not a failure. Distinct from
    /// [`Self::Unsupported`] so the HTTP layer can answer 4xx instead of
    /// telling operators the file is broken and monitoring the server is
    /// failing.
    LimitExceeded(String),
    /// Pixel bookkeeping failed (internal bug).
    Raster(RasterError),
}

impl fmt::Display for CodecError {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(msg) => write!(f, "unsupported master: {msg}"),
            Self::Corrupt(msg) => write!(f, "corrupt master: {msg}"),
            Self::LimitExceeded(msg) => write!(f, "limit exceeded: {msg}"),
            Self::Raster(err) => write!(f, "pixel bookkeeping: {err}"),
        }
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
impl Error for CodecError {}

impl From<RasterError> for CodecError {
    #[inline]
    fn from(err: RasterError) -> Self {
        Self::Raster(err)
    }
}

impl From<tiff::TiffError> for CodecError {
    #[inline]
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "matches an upstream `#[non_exhaustive]` enum, so the wildcard \
              is REQUIRED rather than chosen — measured: deleting it \
              gives `error[E0004]: non-exhaustive patterns: `_` not \
              covered`. The lint asks for something the compiler refuses."
    )]
    fn from(err: tiff::TiffError) -> Self {
        match err {
            tiff::TiffError::UnsupportedError(inner) => Self::Unsupported(inner.to_string()),
            other => Self::Corrupt(other.to_string()),
        }
    }
}

/// An opened pyramidal/tiled TIFF master.
pub struct TiffPyramid<R: Read + Seek> {
    /// The open TIFF reader, positioned at `current_ifd`.
    decoder: Decoder<R>,
    /// The full-resolution level, which every pyramid has.
    base: LevelInfo,
    /// The reduced levels, largest first, as the IFD chain presents them.
    reduced: Vec<LevelInfo>,
    /// IFD index the decoder currently points at, to avoid useless seeks.
    current_ifd: usize,
}

impl<R: Read + Seek> fmt::Debug for TiffPyramid<R> {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TiffPyramid")
            .field("base", &self.base)
            .field("reduced", &self.reduced)
            .field("current_ifd", &self.current_ifd)
            .finish_non_exhaustive()
    }
}

impl<R: Read + Seek> TiffPyramid<R> {
    /// Open a TIFF and survey its pyramid structure.
    ///
    /// # Errors
    ///
    /// [`CodecError::Unsupported`] for masters outside the supported
    /// matrix (untiled, mixed layouts); [`CodecError::Corrupt`] for
    /// malformed files.
    #[inline]
    pub fn open(reader: R) -> Result<Self, CodecError> {
        let mut decoder = Decoder::new(reader)?;
        let (full_w, _) = decoder.dimensions()?;
        let base = survey_level(&mut decoder, 0, full_w)?;
        let mut reduced = Vec::new();
        let mut last = base;
        while decoder.more_images() {
            decoder.next_image()?;
            last = survey_level(&mut decoder, last.ifd.saturating_add(1), full_w)?;
            reduced.push(last);
        }
        // The pyramid contract: strictly descending levels. A same-size or
        // growing "level" means this is a multi-page document, not a
        // pyramid.
        for (larger, smaller) in iter::once(&base).chain(&reduced).zip(&reduced) {
            if smaller.width >= larger.width || smaller.height >= larger.height {
                return Err(CodecError::Unsupported(
                    "multiple full-size images (multi-page TIFF?), not a pyramid".to_owned(),
                ));
            }
        }
        Ok(Self {
            decoder,
            base,
            reduced,
            current_ifd: last.ifd,
        })
    }

    /// Pyramid levels, largest first.
    #[must_use]
    #[inline]
    pub fn levels(&self) -> Vec<LevelInfo> {
        self.every_level().copied().collect()
    }

    /// The full-resolution level, then the reduced ones, largest first.
    fn every_level(&self) -> impl Iterator<Item = &LevelInfo> {
        iter::once(&self.base).chain(&self.reduced)
    }

    /// Pick the smallest level that still has enough detail for a
    /// downscale factor of `needed` (full-res pixels per output pixel).
    #[must_use]
    #[inline]
    pub fn level_for_scale(&self, needed: f64) -> &LevelInfo {
        self.reduced
            .iter()
            .filter(|level| f64::from(level.scale_factor) <= needed.max(1.0))
            .max_by_key(|level| level.scale_factor)
            .unwrap_or(&self.base)
    }

    /// Decode the axis-aligned region `(x, y, w, h)` — in *this level's*
    /// coordinates — by decoding exactly the tiles it touches.
    ///
    /// # Errors
    ///
    /// Propagates decode failures; rejects out-of-bounds requests as
    /// [`CodecError::Corrupt`] (they indicate a caller bug, not a client
    /// error — the evaluation layer already clipped).
    #[inline]
    pub fn decode_region(
        &mut self,
        level_ifd: usize,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<Raster, CodecError> {
        let level = *self
            .every_level()
            .find(|level| level.ifd == level_ifd)
            .ok_or_else(|| CodecError::Corrupt(format!("no level with IFD {level_ifd}")))?;
        let (Some(right), Some(bottom)) = (
            edge_within(x, width, level.width),
            edge_within(y, height, level.height),
        ) else {
            return Err(CodecError::Corrupt(
                "region outside level bounds".to_owned(),
            ));
        };
        let (Some(tile_width), Some(tile_height)) = (
            NonZeroU32::new(level.tile_width),
            NonZeroU32::new(level.tile_height),
        ) else {
            return Err(CodecError::Corrupt("level has empty tiles".to_owned()));
        };
        if self.current_ifd != level.ifd {
            self.decoder.seek_to_image(level.ifd)?;
            self.current_ifd = level.ifd;
        }
        let tiles_across = level.width.div_ceil(tile_width.get());

        let mut out: Option<Raster> = None;
        for tile_row in covering(y, height, tile_height) {
            for tile_col in covering(x, width, tile_width) {
                let index = tile_row
                    .saturating_mul(tiles_across)
                    .saturating_add(tile_col);
                let tile = self.decode_tile(level, index)?;
                let out_buf = match &mut out {
                    Some(buf) => buf,
                    None => out.insert(tile.zeroed_like(width, height)?),
                };
                // Intersect this tile's footprint with the request.
                let tile_left = tile_col.saturating_mul(tile_width.get());
                let tile_top = tile_row.saturating_mul(tile_height.get());
                let left = x.max(tile_left);
                let top = y.max(tile_top);
                out_buf.blit(
                    &tile,
                    CopyRect {
                        src_x: left.saturating_sub(tile_left),
                        src_y: top.saturating_sub(tile_top),
                        width: right
                            .min(tile_left.saturating_add(tile.width()))
                            .saturating_sub(left),
                        height: bottom
                            .min(tile_top.saturating_add(tile.height()))
                            .saturating_sub(top),
                    },
                    left.saturating_sub(x),
                    top.saturating_sub(y),
                )?;
            }
        }
        out.ok_or_else(|| CodecError::Corrupt("empty region decode".to_owned()))
    }

    /// Decode one tile of one pyramid level into a raster. The tiff crate
    /// hands back edge-clipped dimensions for boundary tiles.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] if the TIFF reader rejects the chunk, and
    /// [`CodecError::Unsupported`] for a colour type this crate does not
    /// carry.
    fn decode_tile(&mut self, level: LevelInfo, index: u32) -> Result<Raster, CodecError> {
        let (data_w, data_h) = self.decoder.chunk_data_dimensions(index);
        let colortype = self.decoder.colortype()?;
        let result = self.decoder.read_chunk(index)?;
        raster_from_decoded(result, colortype, data_w, data_h, level)
    }
}

/// Read the level the decoder points at, IFD number `ifd` of a pyramid
/// `full_w` pixels wide.
///
/// # Errors
///
/// [`CodecError::Unsupported`] when the level is not tiled, and
/// [`CodecError::Corrupt`] when its dimensions cannot be read.
#[expect(
    clippy::float_arithmetic,
    reason = "Image API 3.0 §5.4, Tiles: `scaleFactors` are whole numbers, and a \
              level's sides were rounded when it was made, so its factor is \
              the nearest whole number to their ratio."
)]
fn survey_level<R>(
    decoder: &mut Decoder<R>,
    ifd: usize,
    full_w: u32,
) -> Result<LevelInfo, CodecError>
where
    R: Read + Seek,
{
    let (width, height) = decoder.dimensions()?;
    if decoder.get_chunk_type() != ChunkType::Tile {
        return Err(CodecError::Unsupported(format!(
            "IFD {ifd} is not tiled; this master will serve slowly — \
            convert with: vips tiffsave in.tif out.tif --tile --pyramid"
        )));
    }
    let (tile_width, tile_height) = decoder.chunk_dimensions();
    let scale_factor = (f64::from(full_w) / f64::from(width))
        .round()
        .to_u32()
        .unwrap_or(1);
    Ok(LevelInfo {
        ifd,
        width,
        height,
        tile_width,
        tile_height,
        scale_factor: scale_factor.max(1),
    })
}

/// Turn one decoded TIFF chunk into a [`Raster`], converting `YCbCr`
/// samples to RGB.
///
/// M0 supports 8-bit gray and RGB; the M2 matrix widens this.
///
/// # Errors
///
/// [`CodecError::Unsupported`] for a bit depth or colour type outside
/// the supported matrix, and [`CodecError::Corrupt`] when the decoded
/// buffer is shorter than the declared dimensions require.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "matches an upstream `#[non_exhaustive]` enum, so the wildcard \
              is REQUIRED rather than chosen — measured: deleting it \
              gives `error[E0004]: non-exhaustive patterns: `_` not \
              covered`. The lint asks for something the compiler refuses."
)]
#[expect(
    clippy::float_arithmetic,
    reason = "ITU-T T.871 (JFIF), the full-range BT.601 conversion of YCbCr to \
              RGB: chroma is stored with 128 as its zero, and its weights \
              are fractions."
)]
fn raster_from_decoded(
    result: DecodingResult,
    colortype: ColorType,
    width: u32,
    height: u32,
    level: LevelInfo,
) -> Result<Raster, CodecError> {
    let DecodingResult::U8(mut data) = result else {
        return Err(CodecError::Unsupported(format!(
            "sample format {colortype:?} not yet in the supported matrix"
        )));
    };
    let layout = match colortype {
        ColorType::Gray(8) => Layout::Gray8,
        ColorType::RGB(8) | ColorType::YCbCr(8) => Layout::Rgb8,
        other => {
            return Err(CodecError::Unsupported(format!(
                "color type {other:?} not yet in the supported matrix \
                (level {}×{})",
                level.width, level.height
            )));
        }
    };
    let samples = layout.buffer_len(width, height)?;
    if data.len() < samples {
        return Err(CodecError::Corrupt("short tile data".to_owned()));
    }
    data.truncate(samples);
    if colortype == ColorType::YCbCr(8) {
        // For JPEG-compressed tiles the tiff crate keeps the JPEG
        // decoder's *input* colorspace, so the buffer holds
        // interleaved, already-upsampled Y′CbCr samples — the
        // conversion to RGB is ours (JPEG full-range BT.601). SPIKE 1
        // caught exactly this: treating these samples as RGB produced
        // a mean channel error of 89/255 against the libjpeg golden.
        for px in data.as_chunks_mut::<3>().0 {
            let [y, cb, cr] = px.map(f64::from);
            let red = 1.402_f64.mul_add(cr - 128.0, y);
            let green =
                0.714_136_f64.mul_add(-(cr - 128.0), 0.344_136_f64.mul_add(-(cb - 128.0), y));
            let blue = 1.772_f64.mul_add(cb - 128.0, y);
            *px = [red, green, blue]
                .map(|value| value.round().clamp(0.0, 255.0).to_u8().unwrap_or(0));
        }
    }
    Ok(Raster::new(width, height, layout, data)?)
}

impl<R: Read + Seek + Send> Master for TiffPyramid<R> {
    /// A pyramidal TIFF carries no advisory: the pyramid is what makes
    /// region decoding cheap, so there is nothing to warn an operator
    /// about.
    #[inline]
    fn advisories(&self) -> Vec<String> {
        // mutants:equivalent replace <impl Master for TiffPyramid<R>>::advisories -> Vec<String> with vec![]: another spelling of the same empty list
        Vec::new()
    }

    /// No-op: the TIFF decoder has no internal thread pool to gate.
    #[inline]
    fn set_internal_parallelism(&mut self, _allow: bool) {}

    #[inline]
    fn dimensions(&self) -> (u32, u32) {
        (self.base.width, self.base.height)
    }

    /// The info.json ingredients derived from the actual pyramid: tile
    /// size with the real scale factors, and one `sizes` entry per level
    /// (ascending), so viewers request only natively-cheap tiles.
    #[inline]
    fn describe(&self) -> ImageDescription {
        let base = self.base;
        let scale_factors: Vec<u32> = self.every_level().map(|level| level.scale_factor).collect();
        let tiles = vec![TileSet {
            width: base.tile_width,
            height: if base.tile_height == base.tile_width {
                None
            } else {
                Some(base.tile_height)
            },
            scale_factors,
        }];
        let mut sizes: Vec<SizeEntry> = self
            .every_level()
            .map(|level| SizeEntry {
                width: level.width,
                height: level.height,
            })
            .collect();
        sizes.reverse(); // ascending by width, per spec recommendation
        ImageDescription {
            width: base.width,
            height: base.height,
            tiles,
            sizes,
        }
    }

    #[inline]
    fn decode_crop(&mut self, crop: CropRect, needed: f64) -> Result<Raster, CodecError> {
        // Pick the pyramid level with just enough detail, then map the
        // full-resolution crop into that level's coordinates.
        let level = *self.level_for_scale(needed);
        let factor = NonZeroU32::new(level.scale_factor).unwrap_or(NonZeroU32::MIN);
        let columns = covering(crop.x, crop.width, factor);
        let rows = covering(crop.y, crop.height, factor);
        let left = columns.start.min(level.width.saturating_sub(1));
        let top = rows.start.min(level.height.saturating_sub(1));
        let region_w = columns.end.min(level.width).saturating_sub(left).max(1);
        let region_h = rows.end.min(level.height).saturating_sub(top).max(1);
        self.decode_region(level.ifd, left, top, region_w, region_h)
    }
}

#[cfg(test)]
mod tests;
