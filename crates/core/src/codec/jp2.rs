// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! JP2 / HTJ2K masters via the pure-Rust `j2k` crate — the capability no
//! `OpenJPEG`-based incumbent has, validated bit-exact against `OpenJPEG` by
//! SPIKE 2.

extern crate alloc;

use alloc::collections::BTreeSet;
use core::{fmt, iter, num::NonZeroU32, ops::Range};

use j2k::{
    CodecError as _, CompressedTransferSyntax, CpuDecodeParallelism, J2kColorSpec, J2kDecoder,
    J2kError, J2kFileMetadata, J2kReferenceGrid, J2kScratchPool, J2kSupportInfo, J2kView,
    PixelFormat, Rect,
};

use super::{
    Advice, CodecError, Commands, Ladder, LevelInfo, Master, MasterKind, Remedy, Scale, Step,
    outside_the_matrix, sides, unread_colour,
};
use crate::{
    colour::{Conversion, Depth, Engine, Model, Samples, Statement},
    eval::CropRect,
    image::{Layout, Raster},
    info::ImageDescription,
};

/// The name a command reads a JP2 by.
pub(super) const INPUT: &str = "in.jp2";

/// The marker a codestream starts with (SOC, ITU-T T.800, A.4.1).
const START: [u8; 2] = [0xFF, 0x4F];

/// The code of the marker a tile-part starts with (SOT, ITU-T T.800, A.4.2).
const TILE_PART: u8 = 0x90;

/// The marker a codestream ends with (EOC, ITU-T T.800, A.4.4).
const END: [u8; 2] = [0xFF, 0xD9];

/// What makes a master whose every component has a sample at each level's first
/// pixel. No command does: libvips does not read components that differ in
/// size, and `opj_decompress` 2.5.4 rounds their colours another way.
const EVENLY_SAMPLED: Remedy = Remedy::words(
    "encode it again from its source, at the grid's origin or with no component subsampled",
);

/// What makes an HTJ2K copy of a master of this `layout`, in tiles and at six
/// resolution levels.
///
/// `ojph_compress` reads a TIFF of 8-bit or 16-bit samples alone, and a PNM
/// file of any depth, but a gray one under its own extension.
fn to_htj2k(layout: Layout) -> Remedy {
    let decompressed = match layout {
        Layout::Gray8 => "plain.pgm",
        Layout::Rgb8 => "plain.ppm",
    };
    let output = "out.j2c";
    Remedy::commands(Commands::new(
        INPUT,
        vec![Step::program(
            "opj_decompress",
            &["-i", INPUT, "-o", decompressed],
        )],
        Step::program(
            "ojph_compress",
            &[
                "-i",
                decompressed,
                "-o",
                output,
                "-reversible",
                "true",
                "-num_decomps",
                "5",
                "-tile_size",
                "{1024,1024}",
            ],
        ),
        output,
    ))
}

/// Whether a test shows that the commands of [`to_htj2k`] keep every pixel of
/// such a file.
///
/// They do not where its colour is luma and chroma, or its chroma is
/// subsampled: `opj_decompress` 2.5.4 rounds the RGB of those another way. Of
/// a lossy file, one build of it decodes other samples than another build.
fn is_kept_by_htj2k(support: &J2kSupportInfo) -> bool {
    let is_proven = support.components.first().is_some_and(|first| {
        !first.signed
            && matches!(first.bit_depth, 1 | 4 | 8 | 10 | 12 | 16)
            && matches!((first.x_rsiz, first.y_rsiz), (1, 1) | (2, 2))
            && support.components.iter().all(|each| each == first)
    });
    // A codestream alone does not say what its colour is. A file does: 16 is
    // sRGB, and 17 gray (ISO/IEC 15444-1, Table I.10).
    let is_plain = support.file_metadata.as_ref().is_none_or(|file| {
        !file.has_channel_definition
            && matches!(
                file.primary_color_spec(),
                Some(J2kColorSpec::Enumerated { value: 16 | 17 })
            )
    });
    let is_lossless = matches!(
        support.transfer_syntax,
        CompressedTransferSyntax::Jpeg2000Lossless | CompressedTransferSyntax::HtJpeg2000Lossless
    );
    is_lossless && is_proven && is_plain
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
    /// Which of the four kinds of JPEG 2000 file it is.
    kind: MasterKind,
    /// The resolution levels requests are served from, each numbered by how
    /// many times it halves the full image: the codestream's, as far as the
    /// decoder reads them right.
    ladder: Ladder,
    /// The decoder's output format, and the raster layout it becomes: gray
    /// for a file of one channel, RGB for one of three.
    output: (PixelFormat, Layout),
    /// How the samples of that format become sRGB.
    colour: Conversion,
    /// Why it has no reduced level, where the codestream is not the reason.
    full_size_only: Option<FullSizeOnly>,
    /// Whether it is lossless, in the block coding that came before HTJ2K's.
    is_classic_lossless: bool,
    /// Whether an HTJ2K copy made by [`to_htj2k`] holds its pixels.
    is_kept_by_htj2k: bool,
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
            .field("kind", &self.kind)
            .field("ladder", &self.ladder)
            .field("output", &self.output)
            .field("colour", &self.colour)
            .field("full_size_only", &self.full_size_only)
            .field("is_classic_lossless", &self.is_classic_lossless)
            .field("is_kept_by_htj2k", &self.is_kept_by_htj2k)
            .field("sides", &self.sides)
            .field("tile", &self.tile)
            .field("parallelism", &self.parallelism)
            .finish_non_exhaustive()
    }
}

impl Jp2Master {
    /// Parse the header and survey the codestream structure. `engine` makes what
    /// converts the samples by the file's profile, where it has one.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the stream does not parse, its header
    /// cannot be read as it is written, its codestream lacks a tile or has
    /// markers that do not lead from one to the next, or its file has a palette
    /// or a component mapping without the other;
    /// [`CodecError::Unsupported`] for a file outside the matrix: neither
    /// gray nor RGB, or of a kind the decoder does not read, or reads wrong.
    #[inline]
    pub fn new(mut bytes: Vec<u8>, engine: &Engine) -> Result<Self, CodecError> {
        let view = J2kView::parse(&bytes).map_err(|err| refusal(&err, "parse"))?;
        // No input reaches this refusal: `j2k` 0.15.1 inspects every file it
        // opens, and has its `Option` for its callers alone.
        let Some(support) = view.support_info() else {
            return Err(CodecError::corrupt(
                "JP2 parse: the header cannot be read as it is written, so what the file \
                holds is not known",
            ));
        };
        let mapped = match &support.file_metadata {
            Some(file) => mapped_channels(file)?,
            None => None,
        };
        let channels = mapped.unwrap_or_else(|| support.info.components.into());
        let resolution_levels = support.info.resolution_levels;
        let tiles = support
            .info
            .tile_layout
            .map_or(0, |layout| layout.tiles_x.saturating_mul(layout.tiles_y));
        let samplings: Vec<(u8, u8)> = support
            .components
            .iter()
            .map(|each| (each.x_rsiz, each.y_rsiz))
            .collect();
        let is_classic_lossless =
            support.transfer_syntax == CompressedTransferSyntax::Jpeg2000Lossless;
        let is_kept_by_htj2k = is_kept_by_htj2k(support);
        let deepest = support.components.iter().map(|each| each.bit_depth).max();
        let depth = Depth::holding(deepest.unwrap_or(8).into());
        let profile = support
            .file_metadata
            .as_ref()
            .and_then(J2kFileMetadata::icc_profile)
            .map(|stated| Statement::Profile(stated.into()));
        let (model, layout) = model_of(channels)?;
        let parsed = if profile.is_some() {
            drop(view);
            replace_profile(&mut bytes, model);
            J2kDecoder::new(&bytes)
        } else {
            J2kDecoder::from_view(view)
        };
        let mut decoder = parsed.map_err(|err| refusal(&err, "parse"))?;
        let grid = decoder.reference_grid();
        let colour = engine.conversion(profile, model, depth);
        let output = format_of(model, depth, &colour);
        // The channels may be another colour's than their number says.
        decoder
            .region_decode_plan(output, Rect::full(grid.image_size), 0)
            .map_err(|err| refusal(&err, "plan"))?;
        let missing = missing_tiles(&bytes, tiles)?;
        if missing > 0 {
            return Err(CodecError::corrupt(format!(
                "JP2 plan: the codestream lacks {missing} of its {tiles} tiles"
            )));
        }
        let (columns, rows) = sides_of(&grid);
        // `j2k` 0.15.1 leaves a component at zero in the pixels before its
        // first sample, which are there when it is subsampled more than
        // another and the image's corner is off its samples: a wrong colour.
        let is_read_right = |factor: NonZeroU32| {
            samplings.iter().all(|&(across, down)| {
                !columns.starts_before(across, factor) && !rows.starts_before(down, factor)
            })
        };
        if !is_read_right(NonZeroU32::MIN) {
            return Err(CodecError::Unsupported {
                what: "a JP2 whose first row or column comes before a subsampled component's \
                    first sample"
                    .to_owned(),
                remedy: EVENLY_SAMPLED,
            });
        }
        let mut factors = halvings(resolution_levels).peekable();
        let full_size_only = if mapped.is_some() {
            Some(FullSizeOnly::Palette)
        } else {
            factors
                .peek()
                .filter(|&&half| !is_read_right(half))
                .map(|_| FullSizeOnly::LateSamples)
        };
        let ((left, width), (top, height)) = (columns.samples(), rows.samples());
        let size = sides(width, height)?;
        // A later level may be read right again: the ladder has no gaps.
        let levels =
            factors.take_while(|&factor| full_size_only.is_none() && is_read_right(factor));
        let ladder = Ladder::on_grid((left, top), size, levels);
        let (tile_width, tile_height) = grid.tile_size;
        let kind = kind_of(&bytes);
        Ok(Self {
            bytes,
            kind,
            ladder,
            output: (output, layout),
            colour,
            full_size_only,
            is_classic_lossless,
            is_kept_by_htj2k,
            sides: (columns, rows),
            tile: (
                Scale::one_to(columns.sampling).up(tile_width),
                Scale::one_to(rows.sampling).up(tile_height),
            ),
            parallelism: CpuDecodeParallelism::Serial,
        })
    }
}

/// The kind of a JPEG 2000 `file` that the decoder has opened: with boxes
/// around its codestream or none, and in one block coding or the other.
fn kind_of(file: &[u8]) -> MasterKind {
    let is_bare = file.starts_with(&START);
    match (is_bare, codestream_of(file).is_some_and(is_high_throughput)) {
        (false, false) => MasterKind::Jp2,
        (false, true) => MasterKind::Jph,
        (true, false) => MasterKind::Jpeg2000Codestream,
        (true, true) => MasterKind::Htj2kCodestream,
    }
}

/// Whether a `codestream` says that it is HTJ2K, by bit 14 of `Rsiz`. That is
/// the first field of the size segment, which directly follows the start
/// (ITU-T T.800, A.5.1, and T.814, Annex A).
fn is_high_throughput(codestream: &[u8]) -> bool {
    // The start, the segment's marker and its length are two bytes each.
    codestream.get(6).is_some_and(|high| high & 0x40 != 0)
}

/// What the samples of so many `channels` are, and the layout they are served
/// in.
///
/// # Errors
///
/// [`CodecError::Unsupported`] when they are neither gray nor RGB.
fn model_of(channels: usize) -> Result<(Model, Layout), CodecError> {
    match channels {
        1 => Ok((Model::Gray, Layout::Gray8)),
        3 => Ok((Model::Rgb, Layout::Rgb8)),
        _ => Err(outside_the_matrix(
            format_args!("a JP2 of {channels} channels, not gray or RGB"),
            INPUT,
        )),
    }
}

/// The decoder's format for samples of a `model`: of 16 bits where they are
/// converted by `colour` from that `depth`, and otherwise of 8, to which the
/// decoder rounds them.
const fn format_of(model: Model, depth: Depth, colour: &Conversion) -> PixelFormat {
    let is_deep = matches!(depth, Depth::Sixteen) && colour.is_needed();
    match (model, is_deep) {
        (Model::Gray | Model::GrayAlpha, true) => PixelFormat::Gray16,
        (Model::Gray | Model::GrayAlpha, false) => PixelFormat::Gray8,
        (Model::Rgb | Model::RgbAlpha | Model::Cmyk, true) => PixelFormat::Rgb16,
        (Model::Rgb | Model::RgbAlpha | Model::Cmyk, false) => PixelFormat::Rgb8,
    }
}

/// How many channels a palette and a component mapping make of the codestream's
/// components, in a `file` that has the two.
///
/// The standard has neither without the other (ISO/IEC 15444-1, I.5.3.5).
/// `j2k` 0.15.1 opens a file with one alone: it ignores a mapping, and maps
/// every column of a palette.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when the file has one of them alone.
fn mapped_channels(file: &J2kFileMetadata) -> Result<Option<usize>, CodecError> {
    match (file.has_palette, file.has_component_mapping) {
        (true, true) => Ok(Some(file.component_mappings.len())),
        (false, false) => Ok(None),
        (true, false) => Err(CodecError::corrupt(
            "JP2 parse: a palette box (pclr) with no component mapping box (cmap)",
        )),
        (false, true) => Err(CodecError::corrupt(
            "JP2 parse: a component mapping box (cmap) with no palette box (pclr)",
        )),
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

/// How many of the `declared` tiles of `file`, which the decoder has opened,
/// have no tile-part. A tile-part that is there and holds no data is left to
/// the decoder: a sound tile may need none.
///
/// `j2k` 0.15.1 reads a segment of the main header by its content and ignores
/// a wrong length (<https://github.com/frames-sg/j2k/issues/500>), and decodes
/// a tile that is not there to mid-gray
/// (<https://github.com/frames-sg/j2k/issues/502>). The count goes when a
/// release refuses a file that lacks a tile or says that it is not whole.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when the markers do not lead from one to the next:
/// from the start to the first tile-part, or from there to the end.
fn missing_tiles(file: &[u8], declared: u32) -> Result<u32, CodecError> {
    let parts = first_tile_part(file).ok_or_else(|| {
        CodecError::corrupt(
            "JP2 plan: the segments of the codestream's main header do not lead to its first \
            tile-part",
        )
    })?;
    let present = tiles_present(parts).ok_or_else(|| {
        CodecError::corrupt(
            "JP2 plan: the length of a tile-part does not lead to the next, or to the \
            codestream's end",
        )
    })?;
    Ok(declared.saturating_sub(present))
}

/// The codestream in `file` from its first tile-part on. `None` where the
/// segments of its main header do not lead there.
fn first_tile_part(file: &[u8]) -> Option<&[u8]> {
    let mut rest = codestream_of(file)?.strip_prefix(&START)?;
    while !rest.starts_with(&[0xFF, TILE_PART]) {
        rest = after_marker(rest)?;
    }
    Some(rest)
}

/// How many tiles the tile-parts that `rest` starts with are of. `None` where
/// the length of one leads neither to another nor to the end marker.
fn tiles_present(mut rest: &[u8]) -> Option<u32> {
    let mut present = BTreeSet::new();
    while !rest.starts_with(&END) {
        let (&[0xFF, TILE_PART, _, _, high, low, length @ ..], _) =
            rest.split_first_chunk::<10>()?
        else {
            return None;
        };
        present.insert([high, low]);
        rest = match usize::try_from(u32::from_be_bytes(length)).ok()? {
            // The last: it ends with the codestream.
            0 => break,
            size => rest.get(size..)?,
        };
    }
    u32::try_from(present.len()).ok()
}

/// The codestream in `file`: all of it, or the contents of its first `jp2c`
/// box (ISO/IEC 15444-1, I.4 and I.5.4). `None` where there is none.
#[must_use = "this only finds the codestream: nothing in it is checked or decoded"]
#[inline]
pub fn codestream_of(file: &[u8]) -> Option<&[u8]> {
    if file.starts_with(&START) {
        return Some(file);
    }
    let codestream = place_of(file, 0..file.len(), *b"jp2c").next()?;
    file.get(codestream)
}

/// Where the contents of each box of a `kind` are in `file`, of those directly
/// `within` a part of it (ISO/IEC 15444-1, I.4).
fn place_of(
    file: &[u8],
    within: Range<usize>,
    kind: [u8; 4],
) -> impl Iterator<Item = Range<usize>> {
    let mut at = within.start;
    iter::from_fn(move || {
        let rest = file.get(at..within.end)?;
        let (&length, after) = rest.split_first_chunk()?;
        let (&name, contents) = after.split_first_chunk::<4>()?;
        let (header, size) = match u32::from_be_bytes(length) {
            // The last box, to the end.
            0 => (8, rest.len()),
            // The length is in the eight bytes that follow.
            1 => {
                let &long = contents.first_chunk()?;
                (16, usize::try_from(u64::from_be_bytes(long)).ok()?)
            }
            short => (8, usize::try_from(short).ok()?),
        };
        let start = at;
        rest.get(header..size)?;
        at = start.saturating_add(size);
        Some((name, start.saturating_add(header)..at))
    })
    .filter_map(move |(name, contents)| (name == kind).then_some(contents))
}

/// Replace the profile in the JP2 `file`, of samples of a `model`, by the number
/// of sRGB, or of gray on its curve. The decoder then gives the samples as they
/// are stored.
///
/// `j2k` 0.15.1 has no other way to give those of a region at a reduced level
/// whatever the profile is
/// (<https://github.com/monumental-archive/iiif-server/issues/460>). This goes
/// when a release has one.
///
/// The first colour specification box is the one that is applied. It starts
/// with its method, which is 2 or 3 for a profile and 1 for a number, and two
/// bytes that say nothing here. The number has four bytes, and what follows it
/// in the box is not read (ISO/IEC 15444-1, I.5.3.3).
fn replace_profile(file: &mut [u8], model: Model) {
    let number: u32 = if model == Model::Gray { 17 } else { 16 };
    let colour = place_of(file, 0..file.len(), *b"jp2h")
        .flat_map(|header| place_of(file, header, *b"colr"))
        .next();
    if let Some([method, _, _, stated @ ..]) = colour.and_then(|place| file.get_mut(place))
        && let Some(first) = stated.first_chunk_mut()
    {
        *method = 1;
        *first = number.to_be_bytes();
    }
}

/// What follows the marker `header` starts with, and its segment. `None` where
/// there is no marker, or its segment goes past the end.
fn after_marker(header: &[u8]) -> Option<&[u8]> {
    match header {
        // These have no segment (ITU-T T.800, Table A.1).
        [0xFF, 0x30..=0x3F, after @ ..] => Some(after),
        [0xFF, _, segment @ ..] => {
            let &length = segment.first_chunk()?;
            segment.get(usize::from(u16::from_be_bytes(length))..)
        }
        _ => None,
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
    fn kind(&self) -> MasterKind {
        self.kind
    }

    #[inline]
    fn dimensions(&self) -> (NonZeroU32, NonZeroU32) {
        self.ladder.size
    }

    #[inline]
    fn layout(&self) -> Layout {
        let (_, layout) = self.output;
        layout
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
        let (_, layout) = self.output;
        let mut advice = Vec::from_iter(unread_colour(&self.colour));
        if self.ladder.is_large_with_one_level() {
            // More resolution levels would be no use to the first two.
            let (which, remedy) = match self.full_size_only {
                Some(FullSizeOnly::Palette) => {
                    ("with a palette", Remedy::commands(Commands::direct(INPUT)))
                }
                Some(FullSizeOnly::LateSamples) => {
                    ("whose reduced levels are not read right", EVENLY_SAMPLED)
                }
                None => (
                    "with a single resolution level",
                    if self.is_kept_by_htj2k {
                        to_htj2k(layout)
                    } else {
                        Remedy::words("encode it again from its source with resolution levels")
                    },
                ),
            };
            advice.push(Advice {
                what: format!("large JP2 {which}: zoomed-out requests decode the full image"),
                remedy,
            });
        } else if self.ladder.is_large() && self.is_classic_lossless && self.is_kept_by_htj2k {
            advice.push(Advice {
                what: "large lossless JP2 in the classic coding: an HTJ2K copy holds the same \
                    pixels and decodes faster, in a larger file"
                    .to_owned(),
                remedy: to_htj2k(layout),
            });
        }
        advice
    }

    #[inline]
    fn colour(&self) -> Option<&str> {
        self.colour.followed()
    }

    #[inline]
    fn decode_crop(
        &mut self,
        crop: CropRect,
        output: (NonZeroU32, NonZeroU32),
    ) -> Result<Raster, CodecError> {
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
        let (left, width) = columns.points(factor, (region.x, region.width.get()));
        let (top, height) = rows.points(factor, (region.y, region.height.get()));
        let roi = Rect {
            x: left,
            y: top,
            w: width,
            h: height,
        };
        let (across, down) = (region.width.get(), region.height.get());
        let mut decode = |stored: &mut [u8], sample_bytes: usize| {
            let stride = layout.run_len(across).saturating_mul(sample_bytes);
            let mut pool = J2kScratchPool::new();
            decoder
                .decode_region_scaled_pow2_into(&mut pool, stored, stride, fmt, roi, halvings)
                .map_err(|err| CodecError::corrupt(format!("JP2 decode: {err}")))
        };
        if !self.colour.is_needed() {
            let mut out = Raster::zeroed(across, down, layout)?;
            decode(out.data_mut(), 1)?;
            return Ok(out);
        }
        let count = layout.buffer_len(across, down)?;
        let samples = if matches!(fmt, PixelFormat::Gray16 | PixelFormat::Rgb16) {
            let mut stored = vec![0; count.saturating_mul(2)];
            decode(&mut stored, 2)?;
            let (pairs, _) = stored.as_chunks();
            Samples::Sixteen(pairs.iter().copied().map(u16::from_le_bytes).collect())
        } else {
            let mut stored = vec![0; count];
            decode(&mut stored, 1)?;
            Samples::Eight(stored)
        };
        let pixels = self.colour.to_srgb(samples)?;
        Ok(Raster::new(across, down, layout, pixels)?)
    }
}

#[cfg(test)]
mod tests;
