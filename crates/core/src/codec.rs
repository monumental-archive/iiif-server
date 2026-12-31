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
//! Formats: pyramidal/tiled TIFF (this file), JP2/HTJ2K ([`jp2`]), JPEG XL
//! ([`jxl`]), and those decoded whole, plain JPEG, PNG, GIF, WebP, BMP and PNM
//! ([`simple`]).

pub mod jp2;
pub mod jxl;
pub mod simple;

extern crate alloc;

use alloc::sync::Arc;
use core::{
    error::Error,
    fmt, iter,
    num::{NonZeroU32, NonZeroU64},
    ops::{Range, RangeInclusive},
};
use std::io::{self, Read, Seek, SeekFrom};

use num_traits::cast::ToPrimitive as _;
use strum::VariantArray;
use tiff::{
    ColorType, TiffFormatError,
    decoder::ChunkType,
    decoder::{Decoder, DecodingResult, Limits},
    tags::{
        CompressionMethod, PhotometricInterpretation, PlanarConfiguration, Predictor, SampleFormat,
        Tag,
    },
};

use crate::{
    colour::{Conversion, Depth, Engine, Model, OTHER_DEPTH, Samples, Statement, profile_limit},
    eval::CropRect,
    image::{CopyRect, Layout, Raster, RasterError, pixel_count},
    info::{ImageDescription, SizeEntry, TileSet},
};

/// Decompression-bomb ceiling for masters that must be decoded whole (those of
/// [`simple`]): 268 million pixels, i.e.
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
/// [`CodecError::LimitExceeded`] with the `remedy` of the master.
fn guard_resident_pixels(width: u32, height: u32, remedy: &Remedy) -> Result<(), CodecError> {
    if pixel_count(width, height) > MAX_RESIDENT_PIXELS {
        return Err(CodecError::LimitExceeded {
            what: format!(
                "{width}×{height} exceeds the whole-decode ceiling of {MAX_RESIDENT_PIXELS} \
                pixels; masters this large must be pyramidal"
            ),
            remedy: remedy.clone(),
        });
    }
    Ok(())
}

/// The sides of an image whose header declares `width` × `height` pixels,
/// proven not to be zero. Every master takes its own from here when it opens.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when the image has no pixels.
fn sides(width: u32, height: u32) -> Result<(NonZeroU32, NonZeroU32), CodecError> {
    NonZeroU32::new(width)
        .zip(NonZeroU32::new(height))
        .ok_or_else(|| {
            CodecError::corrupt(format!(
                "the header declares {width}\u{d7}{height}, an image with no pixels"
            ))
        })
}

/// A kind of master that this server opens, by the name its standard has.
///
/// It is told from the file's bytes, never from the file's name. A kind is
/// added here and nowhere else: whatever is asked of every kind walks
/// [`MasterKind::VARIANTS`], or is a `match` that does not compile without it.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, strum::Display, strum::VariantArray,
)]
#[strum(serialize_all = "UPPERCASE")]
#[expect(
    clippy::exhaustive_enums,
    reason = "A `match` on it in another crate of this workspace has no \
              wildcard arm, so that a kind added here does not compile \
              there without an arm of its own. `#[non_exhaustive]` would \
              demand the wildcard. No crate here is published."
)]
pub enum MasterKind {
    /// A TIFF, a `BigTIFF` among them.
    Tiff,
    /// A JPEG 2000 codestream of the classic block coding, in boxes.
    Jp2,
    /// An HTJ2K codestream, in boxes.
    Jph,
    /// A JPEG 2000 codestream of the classic block coding, and nothing around
    /// it.
    #[strum(to_string = "JPEG 2000 codestream")]
    Jpeg2000Codestream,
    /// An HTJ2K codestream, and nothing around it.
    #[strum(to_string = "HTJ2K codestream")]
    Htj2kCodestream,
    /// A JPEG.
    Jpeg,
    /// A PNG.
    Png,
    /// A GIF, of which the first frame is the picture.
    Gif,
    /// A WebP, lossy or lossless.
    #[strum(to_string = "WebP")]
    Webp,
    /// A BMP.
    Bmp,
    /// A binary PGM or PPM.
    Pnm,
    /// A JPEG XL, a bare codestream or in boxes.
    #[strum(to_string = "JPEG XL")]
    JpegXl,
}

impl MasterKind {
    /// Every kind there is.
    pub const VARIANTS: &[Self] = <Self as VariantArray>::VARIANTS;
}

/// A master image opened for serving: enough metadata for info.json and
/// the ability to decode any clipped full-resolution crop at (at least)
/// the detail an output scale needs.
pub trait Master: Send {
    /// What kind of file it is.
    fn kind(&self) -> MasterKind;

    /// Full-resolution dimensions.
    fn dimensions(&self) -> (NonZeroU32, NonZeroU32);

    /// The layout [`decode_crop`](Self::decode_crop) gives, whatever it is
    /// asked for: [`Layout::Gray8`] where every crop is gray, and
    /// [`Layout::Rgb8`] where any is not.
    fn layout(&self) -> Layout;

    /// The info.json ingredients derived from the master's actual
    /// structure.
    fn describe(&self) -> ImageDescription;

    /// Decode `crop` (full-resolution coordinates, already clipped by the
    /// evaluation layer) with enough detail for an `output` so many pixels
    /// wide and high. The result may be larger than that: the pipeline
    /// resamples to the exact output size.
    ///
    /// # Errors
    ///
    /// Decode failures; see [`CodecError`].
    fn decode_crop(
        &mut self,
        crop: CropRect,
        output: (NonZeroU32, NonZeroU32),
    ) -> Result<Raster, CodecError>;

    /// What the file says its colours are, by name, where it says so and the
    /// server converts them by it to sRGB.
    fn colour(&self) -> Option<&str>;

    /// `check`-subcommand advice: what keeps this master from being served
    /// quickly or in its own colours, each with its remedy. Empty means
    /// "serves well".
    fn advisories(&self) -> Vec<Advice>;

    /// Whether this decode may use the codec's own internal thread
    /// parallelism. The caller sets it from live pool pressure: idle pool
    /// → allow (better single-request latency), saturated pool → deny
    /// (our workers already own every core; oversubscription costs
    /// throughput). Measured crossover on JP2 region decode, M1 Pro:
    /// idle 39 ms vs 66 ms serial; saturated 68 ops/s parallel vs 81 ops/s
    /// serial. A codec without an internal pool has nothing to set.
    fn set_internal_parallelism(&mut self, allow: bool);

    /// How the stored picture is turned to be the one this master is, where
    /// the file says that it is stored turned. None where it is stored as it
    /// is viewed, or the file does not say.
    #[inline]
    fn orientation(&self) -> Option<Orientation> {
        None
    }
}

/// How a picture that is stored turned or mirrored is brought to the way it
/// is viewed: mirrored left to right where it is mirrored at all, and then
/// turned clockwise by quarters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Orientation {
    /// The number the file gives it.
    value: u32,
    /// Whether it is mirrored.
    is_mirrored: bool,
    /// The quarter turns after that.
    quarters: u8,
}

/// What a file says of the way up it is stored: how it is turned, nothing
/// where it is stored as it is viewed, or why that cannot be read.
type StatedOrientation = Result<Option<Orientation>, String>;

impl Orientation {
    /// What the `value` of an orientation tag says (TIFF 6.0, page 36, which
    /// EXIF takes over).
    ///
    /// # Errors
    ///
    /// It is none of the eight there are.
    fn stated(value: u32) -> StatedOrientation {
        let (is_mirrored, quarters) = match value {
            1 => return Ok(None),
            2 => (true, 0),
            3 => (false, 2),
            4 => (true, 2),
            5 => (true, 3),
            6 => (false, 1),
            7 => (true, 1),
            8 => (false, 3),
            _ => return Err(format!("it is {value}, and there are 1 to 8")),
        };
        Ok(Some(Self {
            value,
            is_mirrored,
            quarters,
        }))
    }

    /// The number the file gives it, from 2 to 8.
    #[inline]
    #[must_use]
    pub const fn value(self) -> u32 {
        self.value
    }

    /// `(across, down)` of the stored picture, as they are of the viewed one,
    /// or the other way round: a quarter turn exchanges them.
    const fn exchanged<T>(self, (across, down): (T, T)) -> (T, T)
    where
        T: Copy,
    {
        if matches!(self.quarters, 1 | 3) {
            (down, across)
        } else {
            (across, down)
        }
    }

    /// The region of the stored picture, of this `size`, that is `crop` of the
    /// viewed one.
    fn stored(self, crop: CropRect, size: (NonZeroU32, NonZeroU32)) -> CropRect {
        let (x, y) = self.exchanged((crop.x, crop.y));
        let (width, height) = self.exchanged((crop.width, crop.height));
        // Counted from the far edge, where the stored side runs the other way.
        let far = |start: u32, length: NonZeroU32, side: NonZeroU32| {
            side.get()
                .saturating_sub(length.get())
                .saturating_sub(start)
        };
        let runs_left = matches!(self.quarters, 2 | 3) != self.is_mirrored;
        let runs_up = matches!(self.quarters, 1 | 2);
        CropRect {
            x: if runs_left { far(x, width, size.0) } else { x },
            y: if runs_up { far(y, height, size.1) } else { y },
            width,
            height,
        }
    }

    /// A region of the stored picture, `raster`, as it is viewed.
    fn viewed(self, raster: Raster) -> Raster {
        let unmirrored = if self.is_mirrored {
            raster.mirror()
        } else {
            raster
        };
        unmirrored.rotate_quarters(self.quarters)
    }
}

/// A master whose file says that it is stored turned, as it is viewed.
struct Viewed {
    /// The picture as it is stored.
    stored: Box<dyn Master>,
    /// How that is turned to be viewed.
    orientation: Orientation,
}

impl Master for Viewed {
    #[inline]
    fn kind(&self) -> MasterKind {
        self.stored.kind()
    }

    #[inline]
    fn dimensions(&self) -> (NonZeroU32, NonZeroU32) {
        self.orientation.exchanged(self.stored.dimensions())
    }

    #[inline]
    fn layout(&self) -> Layout {
        self.stored.layout()
    }

    #[inline]
    fn describe(&self) -> ImageDescription {
        let mut description = self.stored.describe();
        (description.width, description.height) = self
            .orientation
            .exchanged((description.width, description.height));
        for size in &mut description.sizes {
            (size.width, size.height) = self.orientation.exchanged((size.width, size.height));
        }
        for tile in &mut description.tiles {
            // A tile that states no height is square.
            if let Some(height) = &mut tile.height {
                (tile.width, *height) = self.orientation.exchanged((tile.width, *height));
            }
        }
        description
    }

    #[inline]
    fn decode_crop(
        &mut self,
        crop: CropRect,
        output: (NonZeroU32, NonZeroU32),
    ) -> Result<Raster, CodecError> {
        let region = self.orientation.stored(crop, self.stored.dimensions());
        let raster = self
            .stored
            .decode_crop(region, self.orientation.exchanged(output))?;
        Ok(self.orientation.viewed(raster))
    }

    #[inline]
    fn advisories(&self) -> Vec<Advice> {
        self.stored.advisories()
    }

    #[inline]
    fn colour(&self) -> Option<&str> {
        self.stored.colour()
    }

    #[inline]
    fn set_internal_parallelism(&mut self, allow: bool) {
        self.stored.set_internal_parallelism(allow);
    }

    #[inline]
    fn orientation(&self) -> Option<Orientation> {
        Some(self.orientation)
    }
}

/// The master `stored`, as it is viewed by what its file has `stated`.
fn as_viewed(stored: Box<dyn Master>, stated: &StatedOrientation) -> Box<dyn Master> {
    match *stated {
        Ok(Some(orientation)) => Box::new(Viewed {
            stored,
            orientation,
        }),
        Ok(None) | Err(_) => stored,
    }
}

/// The advice on a master whose file has `stated` an orientation that cannot
/// be read, where it has.
fn advice_on_orientation(stated: &StatedOrientation) -> Option<Advice> {
    let why = stated.as_ref().err()?;
    Some(Advice {
        what: format!("its orientation cannot be read, so it is served as stored: {why}"),
        remedy: Remedy::words(
            "if it is shown turned, write its orientation tag again, from 1 to 8",
        ),
    })
}

/// Sniff the container format and open the right decoder. Where the file says
/// that its picture is stored turned, the master is the picture as viewed.
///
/// A TIFF is read as it is decoded, only where a request needs it. A master of
/// any other kind is read whole here, in one read: their decoders are given
/// `&[u8]`, the design spec's acknowledged model for JP2. A file of no
/// supported kind is read no further than its first bytes.
///
/// `engine` makes what converts the master's samples to sRGB, where the file
/// says what its colours are.
///
/// # Errors
///
/// [`CodecError::Unsupported`] with an actionable message for anything
/// outside the supported matrix; [`CodecError::Corrupt`] where the master
/// cannot be read, or is malformed.
#[inline]
pub fn open_master<R>(mut reader: R, engine: &Engine) -> Result<Box<dyn Master>, CodecError>
where
    R: Read + Seek + Send + 'static,
{
    let mut magic = Vec::with_capacity(12);
    Read::take(&mut reader, 12)
        .read_to_end(&mut magic)
        .map_err(|err| CodecError::corrupt(format!("cannot read file header: {err}")))?;
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|err| CodecError::corrupt(format!("cannot rewind: {err}")))?;
    // Classic TIFF in its two byte orders, then BigTIFF in the same two.
    if [b"II*\0", b"MM\0*", b"II+\0", b"MM\0+"]
        .iter()
        .any(|signature| magic.starts_with(*signature))
    {
        let pyramid = TiffPyramid::open(reader, engine)?;
        let stated = pyramid.orientation.clone();
        return Ok(as_viewed(Box::new(pyramid), &stated));
    }
    if magic.get(4..12) == Some(b"jP  \r\n\x87\n".as_slice())
        || magic.starts_with(b"\xFF\x4F\xFF\x51")
    {
        return Ok(Box::new(jp2::Jp2Master::new(read_whole(reader)?, engine)?));
    }
    if let Some(open) = simple::opener(&magic) {
        let master = open(read_whole(reader)?, engine)?;
        let stated = master.orientation.clone();
        return Ok(as_viewed(Box::new(master), &stated));
    }
    // A bare codestream, then the box that a file in boxes starts with.
    if magic.starts_with(b"\xFF\x0A") || magic.starts_with(b"\0\0\0\x0CJXL \r\n\x87\n") {
        return Ok(Box::new(jxl::JxlMaster::new(
            read_whole(reader)?,
            engine,
            MAX_RESIDENT_PIXELS,
        )?));
    }
    let supported: Vec<_> = MasterKind::VARIANTS
        .iter()
        .map(ToString::to_string)
        .collect();
    Err(outside_the_matrix(
        format_args!(
            "unrecognized master format (supported: {})",
            supported.join(", ")
        ),
        "in",
    ))
}

/// Every byte of a master, read at once into a buffer of its length.
///
/// # Errors
///
/// [`CodecError::Corrupt`] where the reader fails or ends before that length,
/// or there is no memory for it: the length is what the file or the store
/// says, and a wrong one is no reason to end the process.
fn read_whole<R>(mut reader: R) -> Result<Vec<u8>, CodecError>
where
    R: Read + Seek,
{
    let mut read = || {
        let length = reader.seek(SeekFrom::End(0))?;
        reader.seek(SeekFrom::Start(0))?;
        let size = usize::try_from(length).map_err(io::Error::other)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).map_err(io::Error::other)?;
        bytes.resize(size, 0);
        reader.read_exact(&mut bytes)?;
        Ok(bytes)
    };
    read().map_err(|err: io::Error| CodecError::corrupt(format!("cannot read master: {err}")))
}

/// What makes a servable copy of a master: words, commands, or words and
/// then commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remedy {
    /// What only the operator can decide, and does before the commands.
    first: Option<&'static str>,
    /// The commands to run.
    commands: Option<Commands>,
}

impl Remedy {
    /// What the operator does, where that is all there is to do.
    const fn words(first: &'static str) -> Self {
        Self {
            first: Some(first),
            commands: None,
        }
    }

    /// Commands that are enough by themselves.
    const fn commands(commands: Commands) -> Self {
        Self {
            first: None,
            commands: Some(commands),
        }
    }

    /// Commands to run once the operator has done what `first` says.
    const fn words_then_commands(first: &'static str, commands: Commands) -> Self {
        Self {
            first: Some(first),
            commands: Some(commands),
        }
    }

    /// The pyramid of the master `input`, once the operator has made it plain:
    /// no test shows that commands alone keep the pixels of its kind.
    fn made_plain_first(input: &'static str) -> Self {
        Self::words_then_commands(MADE_PLAIN, Commands::direct(input))
    }

    /// This one, of a JPEG `in_arithmetic_coding` where it is.
    fn of_a_jpeg(self, in_arithmetic_coding: bool) -> Self {
        let Self { first, commands } = self;
        let windows = if in_arithmetic_coding {
            WindowsBuild::Neither
        } else {
            WindowsBuild::Any
        };
        Self {
            first,
            commands: commands.map(|given| Commands { windows, ..given }),
        }
    }

    /// What a server says of it, on Windows where `is_windows`: libvips' builds
    /// for it do not run every command, or not on every master.
    fn told(&self, is_windows: bool) -> String {
        let words = self.first.unwrap_or_default();
        let Some(commands) = &self.commands else {
            return words.to_owned();
        };
        let (saved, build) = match commands.windows {
            WindowsBuild::All if is_windows => ("", NEEDS_THE_ALL_BUILD),
            WindowsBuild::Neither if is_windows => (SAVED_WITHOUT, ""),
            WindowsBuild::Untold if is_windows => (SAVED_WITHOUT_IF, ""),
            WindowsBuild::Any
            | WindowsBuild::All
            | WindowsBuild::Neither
            | WindowsBuild::Untold => ("", ""),
        };
        let before = match (words, saved) {
            ("", "") => String::new(),
            ("", _) => format!("{saved} first, then "),
            (_, "") => format!("{words}, then "),
            _ => format!("{words}, and {saved}, then "),
        };
        let in_order = commands.in_order.join(" && ");
        format!("{before}convert with: {in_order}{build}")
    }
}

impl fmt::Display for Remedy {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.told(cfg!(windows)))
    }
}

/// What follows commands that libvips' `web` build for Windows does not run.
const NEEDS_THE_ALL_BUILD: &str = " \u{2014} this command needs libvips' `all` build";

/// What makes a JPEG in arithmetic coding one that libvips' builds for Windows
/// read.
const SAVED_WITHOUT: &str = "save it again as a JPEG without arithmetic coding";

/// The same of a TIFF, no tag of which says how its JPEG tiles are coded.
const SAVED_WITHOUT_IF: &str = "if its tiles are in arithmetic coding, save it again without that";

/// Which of libvips' builds for Windows run commands: its `web` build, and its
/// `all` build, which reads more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowsBuild {
    /// Either.
    Any,
    /// The `all` build: `vips` reads the master, and the `web` build reads
    /// neither JP2, BMP nor PNM, nor ZSTD in a TIFF.
    All,
    /// Neither: they hold no decoder of arithmetic coding.
    Neither,
    /// Either, or neither where the JPEG tiles of a TIFF are in arithmetic
    /// coding. No tag says whether they are.
    Untold,
}

/// Commands for a shell in a directory that holds the master, which make its
/// copy beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Commands {
    /// The file the first command reads: the master, under the extension of
    /// its format.
    input: &'static str,
    /// The commands, the first to run first. There is always one.
    in_order: Vec<String>,
    /// The file the last command writes: the copy.
    output: &'static str,
    /// Which of libvips' builds for Windows run them.
    windows: WindowsBuild,
}

impl Commands {
    /// The commands `steps`, and then the one that writes the copy.
    fn new(
        input: &'static str,
        mut steps: Vec<String>,
        last: String,
        output: &'static str,
    ) -> Self {
        steps.push(last);
        Self {
            input,
            in_order: steps,
            output,
            windows: WindowsBuild::Any,
        }
    }

    /// A pyramid of the master `input`, made from it at once.
    fn direct(input: &'static str) -> Self {
        Self::pyramid(input, Vec::new(), &strictly(input))
    }

    /// A pyramid of the master `input`, made from `prepared`, which the last
    /// of `steps` writes. It keeps every pixel of that.
    fn pyramid(input: &'static str, steps: Vec<String>, prepared: &str) -> Self {
        let output = "out.tif";
        let last =
            format!("vips tiffsave {prepared} {output} --tile --pyramid --compression deflate");
        Self {
            windows: if [jp2::INPUT, jxl::INPUT, simple::BMP_INPUT, simple::PNM_INPUT]
                .contains(&input)
            {
                WindowsBuild::All
            } else {
                WindowsBuild::Any
            },
            ..Self::new(input, steps, last, output)
        }
    }

    /// These commands, on a TIFF in this `compression`.
    fn on_a_tiff_in(self, compression: CompressionMethod) -> Self {
        Self {
            windows: if compression == CompressionMethod::ZSTD {
                WindowsBuild::All
            } else if compression == CompressionMethod::ModernJPEG {
                WindowsBuild::Untold
            } else {
                WindowsBuild::Any
            },
            ..self
        }
    }
}

/// The master `input` as an argument that makes `vips` fail where it cannot
/// decode it. It writes black there otherwise, and says that all went well.
/// It takes a tile it cannot decode for a warning, and not for an error.
fn strictly(input: &str) -> String {
    format!("\"{input}[fail_on=warning]\"")
}

/// What keeps a master that is served from being served quickly, or in its own
/// colours.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Advice {
    /// What it is about the master, and what that costs.
    pub what: String,
    /// What makes a copy without it.
    pub remedy: Remedy,
}

impl fmt::Display for Advice {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} \u{2014} {}", self.what, self.remedy)
    }
}

/// The advice on a master whose `colour` its file states in a way that cannot be
/// read, where that is so.
fn unread_colour(colour: &Conversion) -> Option<Advice> {
    colour.unread().map(|why| Advice {
        what: format!(
            "the colour profile cannot be read, and the master is served as sRGB ({why})"
        ),
        remedy: Remedy::words(
            "store it with a profile that can be read, or as sRGB if that is what it is",
        ),
    })
}

/// The refusal of a master for `what` it is, when no one command makes a
/// servable copy of every such file: the operator makes `input` plain first.
fn outside_the_matrix(what: impl fmt::Display, input: &'static str) -> CodecError {
    CodecError::Unsupported {
        what: what.to_string(),
        remedy: Remedy::made_plain_first(input),
    }
}

/// What comes before the commands where they are not enough, and nothing says
/// what is.
const MADE_PLAIN: &str = "make it 8-bit gray or sRGB first";

/// What comes before the commands where the layout alone keeps libvips from
/// reading a TIFF.
const STORED_PLAINLY: &str = "store it with its planes together, in 256 px tiles, first";

/// The name a command reads a TIFF by.
const TIFF_INPUT: &str = "in.tif";

/// How blocks lie along one side of an image: `blocks` of them to every
/// `pixels` pixels, the first of each at the image's edge.
///
/// A tile is one block to every tile side, and a level's pixels are blocks
/// of the full-resolution image's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Scale {
    /// Blocks to every `pixels` pixels.
    blocks: u32,
    /// The pixels they take.
    pixels: NonZeroU32,
}

impl Scale {
    /// One block to every `pixels` pixels.
    const fn one_to(pixels: NonZeroU32) -> Self {
        Self { blocks: 1, pixels }
    }

    /// The whole blocks in `length` pixels.
    fn down(self, length: u32) -> u32 {
        let blocks = pixel_count(length, self.blocks) / NonZeroU64::from(self.pixels);
        u32::try_from(blocks).unwrap_or(u32::MAX)
    }

    /// The blocks it takes to hold `length` pixels.
    fn up(self, length: u32) -> u32 {
        let blocks = pixel_count(length, self.blocks).div_ceil(self.pixels.get().into());
        u32::try_from(blocks).unwrap_or(u32::MAX)
    }

    /// The blocks, counted from zero, that a run of `length` pixels from
    /// `start` touches: they cover the run and never clip it.
    fn covering(self, start: u32, length: u32) -> Range<u32> {
        self.down(start)..self.up(start.saturating_add(length))
    }

    /// Whether `length` pixels drawn as `output` ones are reduced as much as
    /// these blocks reduce them, the reduction rounded up.
    fn is_reached(self, length: NonZeroU32, output: NonZeroU32) -> bool {
        let reduction = length.div_ceil(output);
        pixel_count(self.blocks, reduction.get()) >= u64::from(self.pixels.get())
    }
}

/// The far edge of a run of `length` pixels from `start`, or `None` when
/// the run passes `limit`.
fn edge_within(start: u32, length: NonZeroU32, limit: u32) -> Option<u32> {
    start
        .checked_add(length.get())
        .filter(|&edge| edge <= limit)
}

/// How a level relates to the full-resolution image, its base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Relation {
    /// Both sides are the base's divided by this number, each rounded up or
    /// down.
    Whole(NonZeroU32),
    /// No whole number divides the base so: the level is the base, of this
    /// width and height, drawn at its own size.
    Resized(NonZeroU32, NonZeroU32),
}

/// One resolution level of a master, in its own pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LevelInfo {
    /// Level width in this level's own pixels.
    width: u32,
    /// Level height in this level's own pixels.
    height: u32,
    /// Where its pixels lie on the full-resolution image.
    relation: Relation,
}

impl LevelInfo {
    /// The level an image `width` × `height` whose first pixel is at
    /// `origin` reduces to when its grid is divided by `factor`: the pixels
    /// of the smaller grid from the first inside the image on.
    fn divided(origin: (u32, u32), (width, height): (u32, u32), factor: NonZeroU32) -> Self {
        let scale = Scale::one_to(factor);
        let side = |first: u32, length: u32| {
            scale
                .up(first.saturating_add(length))
                .saturating_sub(scale.up(first))
        };
        Self {
            width: side(origin.0, width),
            height: side(origin.1, height),
            relation: Relation::Whole(factor),
        }
    }

    /// The whole number the full-resolution image is divided by, where
    /// there is one.
    const fn factor(&self) -> Option<NonZeroU32> {
        match self.relation {
            Relation::Whole(factor) => Some(factor),
            Relation::Resized(..) => None,
        }
    }

    /// How its columns and its rows lie on the full-resolution image.
    const fn scales(&self) -> (Scale, Scale) {
        match self.relation {
            Relation::Whole(factor) => (Scale::one_to(factor), Scale::one_to(factor)),
            Relation::Resized(base_width, base_height) => (
                Scale {
                    blocks: self.width,
                    pixels: base_width,
                },
                Scale {
                    blocks: self.height,
                    pixels: base_height,
                },
            ),
        }
    }

    /// Whether an `output` so many pixels wide and high of `crop`, a region
    /// of the full-resolution image, can be drawn from this level.
    ///
    /// On both sides it is no larger than the region at this level, rounded
    /// up as a viewer rounds a tile at the image's edge. That alone would
    /// give a pixel asked at its own size to every level, so on one side at
    /// least the request is a reduction as large as the level's. One is
    /// enough: a tile cut to a pixel by the image's edge is not reduced
    /// across it.
    fn serves(&self, crop: CropRect, (out_width, out_height): (NonZeroU32, NonZeroU32)) -> bool {
        let (across, down) = self.scales();
        let enough = across.up(crop.width.get()) >= out_width.get()
            && down.up(crop.height.get()) >= out_height.get();
        enough
            && (across.is_reached(crop.width, out_width)
                || down.is_reached(crop.height, out_height))
    }

    /// The pixels of this level that `crop`, a region of the
    /// full-resolution image whose first pixel is at `origin`, touches.
    fn region(&self, origin: (u32, u32), crop: CropRect) -> CropRect {
        let (across, down) = self.scales();
        let (x, width) = touched(across, origin.0, (crop.x, crop.width), self.width);
        let (y, height) = touched(down, origin.1, (crop.y, crop.height), self.height);
        CropRect {
            x,
            y,
            width,
            height,
        }
    }
}

/// The pixels of a level, along a side of `side` of them, that a run of
/// `length` pixels from `start` touches, in an image whose first pixel is at
/// `origin`: the first of them, and how many there are.
///
/// There is always one. A level whose sides were rounded down has no pixel
/// for the image's last ones, and one whose grid starts inside the image has
/// none for its first ones: the level's own last or first stands for them.
fn touched(
    scale: Scale,
    origin: u32,
    (start, length): (u32, NonZeroU32),
    side: u32,
) -> (u32, NonZeroU32) {
    let outside = scale.up(origin);
    let run = scale.covering(origin.saturating_add(start), length.get());
    let first = run
        .start
        .saturating_sub(outside)
        .min(side.saturating_sub(1));
    let end = run.end.saturating_sub(outside).min(side);
    let after_first = end.saturating_sub(first.saturating_add(1));
    (first, NonZeroU32::MIN.saturating_add(after_first))
}

/// The whole numbers that divide `side` into `quotient`, rounded down or
/// up. The range is empty when there is none.
fn divisors(side: u32, quotient: NonZeroU32) -> RangeInclusive<u32> {
    // One more pixel is what a divisor too small gives, and one fewer what
    // one too large does. Nothing is too large for a single pixel.
    let too_small = Scale::one_to(quotient.saturating_add(1)).down(side);
    let too_large = NonZeroU32::new(quotient.get().saturating_sub(1))
        .map_or(u32::MAX, |fewer| Scale::one_to(fewer).up(side));
    too_small.saturating_add(1)..=too_large.saturating_sub(1)
}

/// Of the multiples of `step` in `numbers`, the nearest to the ratio of
/// `side` to `quotient`, and the smaller of two as near.
fn nearest_multiple(
    numbers: &RangeInclusive<u32>,
    step: NonZeroU32,
    (side, quotient): (u32, NonZeroU32),
) -> Option<NonZeroU32> {
    let multiple = |count: u32| count.saturating_mul(step.get());
    let first = multiple(Scale::one_to(step).up(*numbers.start()));
    let last = multiple(Scale::one_to(step).down(*numbers.end()));
    if first > last {
        return None;
    }
    let ratio_in_steps = Scale {
        blocks: side,
        pixels: quotient.saturating_mul(step),
    };
    [ratio_in_steps.down(1), ratio_in_steps.up(1)]
        .map(|count| multiple(count).clamp(first, last))
        .into_iter()
        .min_by_key(|&number| pixel_count(number, quotient.get()).abs_diff(side.into()))
        .and_then(NonZeroU32::new)
}

/// The most pixels of an image that is served well from its full size alone.
const SMALL: u64 = 4_000_000;

/// A master's resolution levels, stated once, when it is opened.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Ladder {
    /// Where the image's first pixel is on the grid its levels divide: 0, 0
    /// but for a JPEG 2000 image that lies elsewhere on it.
    origin: (u32, u32),
    /// The full-resolution image's width and height.
    size: (NonZeroU32, NonZeroU32),
    /// The reduced levels, each smaller than the one before.
    reduced: Vec<LevelInfo>,
}

impl Ladder {
    /// The ladder of a master of this `size` with no reduced level yet, its
    /// first pixel at 0, 0.
    fn new(size: (NonZeroU32, NonZeroU32)) -> Self {
        Self::on_grid((0, 0), size, [])
    }

    /// The ladder of a master of this `size` whose first pixel is at
    /// `origin`, and whose reduced levels are its grid divided by each of
    /// `factors`, which grow.
    ///
    /// It ends at a level of one pixel, which no factor makes smaller, or
    /// before one that has none: a grid can be divided until no pixel of it
    /// is inside the image.
    fn on_grid(
        origin: (u32, u32),
        size: (NonZeroU32, NonZeroU32),
        factors: impl IntoIterator<Item = NonZeroU32>,
    ) -> Self {
        let pixels = (size.0.get(), size.1.get());
        let mut reduced = Vec::new();
        let mut last = pixels;
        for factor in factors {
            let level = LevelInfo::divided(origin, pixels, factor);
            let is_last_one_pixel = pixel_count(last.0, last.1) == 1;
            if is_last_one_pixel || level.width == 0 || level.height == 0 {
                break;
            }
            reduced.push(level);
            last = (level.width, level.height);
        }
        Self {
            origin,
            size,
            reduced,
        }
    }

    /// The full-resolution level, which every master has.
    const fn base(&self) -> LevelInfo {
        LevelInfo {
            width: self.size.0.get(),
            height: self.size.1.get(),
            relation: Relation::Whole(NonZeroU32::MIN),
        }
    }

    /// Every level, the full-resolution one first.
    fn levels(&self) -> impl DoubleEndedIterator<Item = LevelInfo> {
        iter::once(self.base()).chain(self.reduced.iter().copied())
    }

    /// Whether the image has more pixels than are decoded quickly.
    fn is_large(&self) -> bool {
        pixel_count(self.size.0.get(), self.size.1.get()) > SMALL
    }

    /// Whether the image is large and has no reduced level, so that a small
    /// picture of it is drawn from every pixel there is.
    fn is_large_with_one_level(&self) -> bool {
        self.reduced.is_empty() && self.is_large()
    }

    /// The level numbered `index`, the full-resolution one being 0.
    fn level(&self, index: usize) -> Option<LevelInfo> {
        self.levels().nth(index)
    }

    /// The level an image `width` × `height` would be below the last one,
    /// or `None` when it is not a smaller version of the same picture.
    fn level_below(&self, width: u32, height: u32) -> Option<LevelInfo> {
        let base = self.base();
        let above = self.reduced.last().unwrap_or(&base);
        // A side of one pixel has nothing smaller to be, and stays one.
        let is_reduced = |side: u32, larger: u32| side < larger || side == 1;
        if (width, height) == (above.width, above.height)
            || !is_reduced(width, above.width)
            || !is_reduced(height, above.height)
        {
            return None;
        }
        // The same shape: the shorter side is within a pixel of the base's
        // scaled as the longer side is. Both are multiplied by the longer.
        let skew = pixel_count(width, base.height).abs_diff(pixel_count(height, base.width));
        if skew > u64::from(base.width.max(base.height)) {
            return None;
        }
        let relation = self
            .factor_below(width, height)
            .map_or(Relation::Resized(self.size.0, self.size.1), Relation::Whole);
        Some(LevelInfo {
            width,
            height,
            relation,
        })
    }

    /// The whole number both sides of the full-resolution image are divided
    /// by, and rounded down or up, to give a level `width` × `height` below
    /// the last one, or `None` when there is none.
    ///
    /// Several numbers fit a small level: 126, 127 and 128 all divide 10000
    /// into 79. A pyramid is built by dividing each level again, so its
    /// factor is a multiple of the one before where such a number fits. The
    /// nearest to the longer side's ratio is taken, which rounding moved the
    /// least.
    fn factor_below(&self, width: u32, height: u32) -> Option<NonZeroU32> {
        let columns = (self.size.0.get(), NonZeroU32::new(width)?);
        let rows = (self.size.1.get(), NonZeroU32::new(height)?);
        let [across, down] = [columns, rows].map(|(side, quotient)| divisors(side, quotient));
        let both = *across.start().max(down.start())..=*across.end().min(down.end());
        let before = self.reduced.last().and_then(LevelInfo::factor);
        [before.unwrap_or(NonZeroU32::MIN), NonZeroU32::MIN]
            .into_iter()
            .find_map(|step| nearest_multiple(&both, step, columns.max(rows)))
    }

    /// The smallest level an `output` so many pixels wide and high of
    /// `crop`, a region of the full-resolution image, can be drawn from:
    /// its number, and the region in its own pixels.
    fn choose(&self, crop: CropRect, output: (NonZeroU32, NonZeroU32)) -> (usize, CropRect) {
        self.reduced
            .iter()
            .enumerate()
            .rev()
            .find(|(_, level)| level.serves(crop, output))
            .map_or((0, crop), |(above, level)| {
                (above.saturating_add(1), level.region(self.origin, crop))
            })
    }

    /// The info.json ingredients: each level's size, the smallest first,
    /// and the factors at which a grid of `tile`s, where there is one, is
    /// natively cheap.
    fn describe(&self, tile: Option<(u32, u32)>) -> ImageDescription {
        let mut scale_factors: Vec<u32> = self
            .levels()
            .filter_map(|level| level.factor())
            .map(NonZeroU32::get)
            .collect();
        // Two levels a pixel apart can be one division, rounded up and then
        // down.
        scale_factors.dedup();
        ImageDescription {
            width: self.size.0,
            height: self.size.1,
            tiles: tile
                .map(|(width, height)| TileSet {
                    width,
                    height: (height != width).then_some(height),
                    scale_factors,
                })
                .into_iter()
                .collect(),
            sizes: self
                .levels()
                .rev()
                .map(|level| SizeEntry {
                    width: level.width,
                    height: level.height,
                })
                .collect(),
        }
    }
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
    Unsupported {
        /// What it is that is not served.
        what: String,
        /// What makes a copy that is.
        remedy: Remedy,
    },
    /// The master is malformed.
    Corrupt {
        /// What is wrong with it.
        what: String,
        /// What mends it, where a command can.
        remedy: Option<Remedy>,
    },
    /// The master is valid but serving it would exceed a deliberate
    /// resource ceiling — a refusal, not a failure. Distinct from
    /// [`Self::Unsupported`] so the HTTP layer can answer 4xx instead of
    /// telling operators the file is broken and monitoring the server is
    /// failing.
    LimitExceeded {
        /// The ceiling, and what the master would take.
        what: String,
        /// What makes a copy that stays under it.
        remedy: Remedy,
    },
    /// Pixel bookkeeping failed (internal bug).
    Raster(RasterError),
}

impl CodecError {
    /// A malformed master that no command mends, for `what` is wrong with it.
    #[inline]
    #[must_use]
    pub fn corrupt<W>(what: W) -> Self
    where
        W: Into<String>,
    {
        Self::Corrupt {
            what: what.into(),
            remedy: None,
        }
    }
}

impl fmt::Display for CodecError {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported { what, remedy } => {
                write!(f, "unsupported master: {what} \u{2014} {remedy}")
            }
            Self::Corrupt { what, remedy: None } => write!(f, "corrupt master: {what}"),
            Self::Corrupt {
                what,
                remedy: Some(remedy),
            } => write!(f, "corrupt master: {what} \u{2014} {remedy}"),
            Self::LimitExceeded { what, remedy } => {
                write!(f, "limit exceeded: {what} \u{2014} {remedy}")
            }
            Self::Raster(err) => write!(f, "pixel bookkeeping: {err}"),
        }
    }
}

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
            tiff::TiffError::UnsupportedError(inner) => outside_the_matrix(inner, TIFF_INPUT),
            // Old-style JPEG may have an image in neither.
            tiff::TiffError::FormatError(TiffFormatError::StripTileTagConflict) => {
                outside_the_matrix(
                    "a TIFF whose image is not in strips alone or in tiles alone",
                    TIFF_INPUT,
                )
            }
            other => Self::corrupt(other.to_string()),
        }
    }
}

/// How the tiles of one image of a TIFF hold its pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Packing {
    /// A tile holds each pixel's samples together, as a raster does.
    Pixels,
    /// A tile holds each pixel's luma and its two chroma samples together.
    YCbCr,
    /// Each of a pixel's samples has a tile of its own, numbered this many
    /// apart.
    Planes(u32),
}

/// What it takes to decode one image of a TIFF, settled when it is opened.
#[derive(Debug, Clone)]
struct Tiling {
    /// A tile's width and height.
    tile: (NonZeroU32, NonZeroU32),
    /// How the tiles hold the pixels.
    packing: Packing,
    /// How the samples become sRGB.
    colour: Conversion,
    /// Bytes in one row of a whole tile, as the decoder writes it.
    row_bytes: usize,
    /// Where each tile is in the file, as [`extents_of`] has it, where they are
    /// JPEGs: each is asked for its frame before it is decoded. Of tiles
    /// compressed otherwise it holds none.
    jpegs: Arc<[(u64, u64)]>,
}

/// An opened pyramidal/tiled TIFF master.
pub struct TiffPyramid<R: Read + Seek> {
    /// The open TIFF reader, positioned at `current_ifd`.
    decoder: Decoder<R>,
    /// What the reader is held to.
    limits: Limits,
    /// The levels, each numbered as its IFD is.
    ladder: Ladder,
    /// The layout of the pixels, the first image's: every level has it.
    layout: Layout,
    /// How each level is stored, in the ladder's order.
    tilings: Vec<Tiling>,
    /// What makes a pyramid of the first image.
    remedy: Remedy,
    /// What the first image says of the way up it is stored. Every level is
    /// the same picture, so none is asked.
    orientation: StatedOrientation,
    /// IFD index the decoder currently points at, to avoid useless seeks.
    current_ifd: usize,
}

impl<R: Read + Seek> fmt::Debug for TiffPyramid<R> {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TiffPyramid")
            .field("ladder", &self.ladder)
            .field("layout", &self.layout)
            .field("tilings", &self.tilings)
            .field("current_ifd", &self.current_ifd)
            .finish_non_exhaustive()
    }
}

impl<R: Read + Seek> TiffPyramid<R> {
    /// Open a TIFF and state its levels, and how each is stored. `engine` makes
    /// what converts their samples, by the first image's profile: a pyramid is
    /// one picture.
    ///
    /// # Errors
    ///
    /// [`CodecError::Unsupported`] for masters outside the supported
    /// matrix (untiled, of other samples than 8-bit or 16-bit gray, RGB and
    /// CMYK, or holding an image that is not a level); [`CodecError::Corrupt`]
    /// for malformed files.
    #[inline]
    pub fn open(reader: R, engine: &Engine) -> Result<Self, CodecError> {
        let limits = Limits::default();
        let mut decoder = Decoder::new(reader)?.with_limits(limits.clone());
        let base = Stored::read(&mut decoder)?;
        let orientation = decoder
            .find_tag_unsigned(Tag::Orientation)
            .map_err(|err| err.to_string())
            .and_then(|value| value.map_or(Ok(None), Orientation::stated));
        let (width, height) = decoder.dimensions()?;
        let size = sides(width, height)?;
        let tile =
            (decoder.get_chunk_type() == ChunkType::Tile).then(|| decoder.chunk_dimensions());
        let remedy = base.remedy((width, height), tile);
        let profile = profile_of(&mut decoder)?;
        let colours = (engine, profile.as_ref());
        let first = tiling_of(&mut decoder, 0, &base, &remedy, (&limits, colours))?;
        let model = first.colour.model();
        let mut tilings = vec![first];
        let mut ladder = Ladder::new(size);
        while decoder.more_images() {
            decoder.next_image()?;
            let ifd = tilings.len();
            let (level_width, level_height) = decoder.dimensions()?;
            let Some(level) = is_marked_reduced(&mut decoder)?
                .then(|| ladder.level_below(level_width, level_height))
                .flatten()
            else {
                return Err(CodecError::Unsupported {
                    what: format!(
                        "IFD {ifd} is not marked as a reduced version of the image before it, \
                        or is not one; a pyramid holds one image and its reductions, and a copy \
                        holds the first image alone"
                    ),
                    remedy,
                });
            };
            let stored = Stored::read(&mut decoder)?;
            let tiling = tiling_of(&mut decoder, ifd, &stored, &remedy, (&limits, colours))?;
            if tiling.colour.model() != model {
                return Err(CodecError::Unsupported {
                    what: format!(
                        "IFD {ifd} is marked as a reduced version of the image before it, and is \
                        another kind of picture; the images of a pyramid are all gray, all RGB or \
                        all CMYK, and a copy holds the first image alone"
                    ),
                    remedy,
                });
            }
            tilings.push(tiling);
            ladder.reduced.push(level);
        }
        let current_ifd = ladder.reduced.len();
        Ok(Self {
            decoder,
            limits,
            ladder,
            layout: layout_of(model),
            tilings,
            remedy,
            orientation,
            current_ifd,
        })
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
        width: NonZeroU32,
        height: NonZeroU32,
    ) -> Result<Raster, CodecError> {
        let (level, tiling) = self
            .ladder
            .level(level_ifd)
            .zip(self.tilings.get(level_ifd).cloned())
            .ok_or_else(|| CodecError::corrupt(format!("no level with IFD {level_ifd}")))?;
        let (Some(right), Some(bottom)) = (
            edge_within(x, width, level.width),
            edge_within(y, height, level.height),
        ) else {
            return Err(CodecError::corrupt("region outside level bounds"));
        };
        if self.current_ifd != level_ifd {
            self.decoder.seek_to_image(level_ifd)?;
            self.current_ifd = level_ifd;
        }
        let (tile_width, tile_height) = tiling.tile;
        let tiles_across = level.width.div_ceil(tile_width.get());

        let mut out = Raster::zeroed(width.get(), height.get(), self.layout)?;
        for tile_row in Scale::one_to(tile_height).covering(y, height.get()) {
            for tile_col in Scale::one_to(tile_width).covering(x, width.get()) {
                let index = tile_row
                    .saturating_mul(tiles_across)
                    .saturating_add(tile_col);
                let tile = self.decode_tile(&tiling, index)?;
                // Intersect this tile's footprint with the request.
                let tile_left = tile_col.saturating_mul(tile_width.get());
                let tile_top = tile_row.saturating_mul(tile_height.get());
                let left = x.max(tile_left);
                let top = y.max(tile_top);
                out.blit(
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
        Ok(out)
    }

    /// Refuse one chunk of the current level by its frame header, where it is
    /// one of these `jpegs`.
    ///
    /// No tag says what kind of JPEG a tile is, and the TIFF reader compares no
    /// tile with another. One that ends before it has the header is damaged,
    /// which the decoder says of it. One longer than the reader's limit is not
    /// read here, for the reader refuses it unread.
    ///
    /// # Errors
    ///
    /// [`CodecError::Unsupported`] when no tile may have such a frame.
    /// [`CodecError::Corrupt`] when the file cannot be read.
    fn refuse_unread_jpeg(&mut self, jpegs: &[(u64, u64)], index: u32) -> Result<(), CodecError> {
        let limit = self.limits.intermediate_buffer_size;
        let Some(extent) = index
            .to_usize()
            .and_then(|at| jpegs.get(at))
            .filter(|(_, length)| length.to_usize().is_some_and(|bytes| bytes <= limit))
        else {
            return Ok(());
        };
        let jpeg = read_extent(self.decoder.inner(), *extent).map_err(tiff::TiffError::IoError)?;
        match frame_header(&jpeg).and_then(fault_of_a_tiles_frame) {
            Some(fault) => Err(CodecError::Unsupported {
                what: format!(
                    "IFD {} has tiles of {fault}, which is not read",
                    self.current_ifd
                ),
                remedy: Remedy::words("export it again from its source"),
            }),
            None => Ok(()),
        }
    }

    /// The samples of one chunk of the current level, as they are stored: rows as
    /// long as a whole tile's, whether or not the image's right edge cuts it.
    ///
    /// # Errors
    ///
    /// [`CodecError::Unsupported`] when it is a JPEG that no tile may be.
    /// [`CodecError::Corrupt`] if the TIFF reader rejects the chunk.
    fn read_samples(&mut self, tiling: &Tiling, index: u32) -> Result<Samples, CodecError> {
        self.refuse_unread_jpeg(&tiling.jpegs, index)?;
        let mut chunk = DecodingResult::U8(Vec::new());
        // Asked for less than a whole tile's width, tiff 0.11.3 reads row by
        // row and skips the padding between, and then takes some sound LZW
        // tiles for cut short (image-rs/image-tiff issue 395).
        self.decoder
            .read_chunk_to_buffer(&mut chunk, index, tiling.row_bytes)?;
        samples_of(chunk)
    }

    /// Decode one tile of the current level into a raster: as wide as every
    /// tile, and as high as what the image has of it.
    ///
    /// # Errors
    ///
    /// As [`Self::read_samples`], for each chunk it is made of.
    fn decode_tile(&mut self, tiling: &Tiling, index: u32) -> Result<Raster, CodecError> {
        let (_, height) = self.decoder.chunk_data_dimensions(index);
        let samples = match tiling.packing {
            Packing::Pixels => self.read_samples(tiling, index)?,
            Packing::YCbCr => rgb_from_ycbcr(self.read_samples(tiling, index)?),
            Packing::Planes(apart) => {
                let planes = (0..tiling.colour.model().samples())
                    .map(|plane| {
                        let ahead = apart.saturating_mul(plane.into());
                        self.read_samples(tiling, index.saturating_add(ahead))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                interleaved(planes)?
            }
        };
        let data = tiling.colour.to_srgb(samples)?;
        let width = tiling.tile.0.get();
        Ok(Raster::new(width, height, self.layout, data)?)
    }
}

/// What the tags of one image of a TIFF say of its samples.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stored {
    /// What a pixel's first samples mean.
    color: PhotometricInterpretation,
    /// Samples to a pixel.
    samples: u16,
    /// What each sample after the colour is: 1 and 2 are alpha
    /// (`ExtraSamples`; TIFF 6.0, page 31).
    extra: Vec<u16>,
    /// Bits to a sample.
    bits: u16,
    /// What kind of number a sample is.
    format: SampleFormat,
    /// Whether a tile holds whole pixels or one sample of each.
    planes: PlanarConfiguration,
    /// How the tiles or strips are compressed.
    compression: CompressionMethod,
    /// What was done to the samples before that.
    predictor: Predictor,
    /// Whether a profile says what the colours are.
    has_profile: bool,
}

impl Stored {
    /// Read the tags of the image the decoder points at.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when one is malformed.
    fn read<R>(decoder: &mut Decoder<R>) -> Result<Self, CodecError>
    where
        R: Read + Seek,
    {
        let first = |values: Option<Vec<u16>>, otherwise| {
            values
                .and_then(|numbers| numbers.first().copied())
                .unwrap_or(otherwise)
        };
        let color = decoder.get_tag_unsigned(Tag::PhotometricInterpretation)?;
        let planes = decoder.find_tag_unsigned(Tag::PlanarConfiguration)?;
        Ok(Self {
            color: PhotometricInterpretation::from_u16(color).ok_or_else(|| {
                outside_the_matrix(format_args!("a TIFF of colour {color}"), TIFF_INPUT)
            })?,
            samples: decoder
                .find_tag_unsigned(Tag::SamplesPerPixel)?
                .unwrap_or(1),
            extra: decoder
                .find_tag_unsigned_vec(Tag::ExtraSamples)?
                .unwrap_or_default(),
            bits: first(decoder.find_tag_unsigned_vec(Tag::BitsPerSample)?, 1),
            format: SampleFormat::from_u16_exhaustive(first(
                decoder.find_tag_unsigned_vec(Tag::SampleFormat)?,
                1,
            )),
            planes: planes
                .and_then(PlanarConfiguration::from_u16)
                .unwrap_or(PlanarConfiguration::Chunky),
            compression: decoder.find_tag_unsigned(Tag::Compression)?.map_or(
                CompressionMethod::None,
                CompressionMethod::from_u16_exhaustive,
            ),
            // The crate refuses a number it does not know before this is read.
            predictor: decoder
                .find_tag_unsigned(Tag::Predictor)?
                .and_then(Predictor::from_u16)
                .unwrap_or(Predictor::None),
            has_profile: decoder.image_ifd().find_entry(Tag::IccProfile).is_some(),
        })
    }

    /// How many of a pixel's samples are its colour.
    fn colour_samples(&self) -> u16 {
        let is_single = matches!(
            self.color,
            PhotometricInterpretation::WhiteIsZero
                | PhotometricInterpretation::BlackIsZero
                | PhotometricInterpretation::RGBPalette
                | PhotometricInterpretation::TransparencyMask
        );
        if is_single {
            1
        } else if self.color == PhotometricInterpretation::CMYK {
            4
        } else {
            3
        }
    }

    /// Whether libvips reads such an image of this `size`, in tiles of the
    /// sides `tile` where it is tiled at all.
    ///
    /// The bounds are those of `libvips/foreign/tiff2vips.c` in 8.19.0. It
    /// reads any image in strips.
    fn is_layout_read(&self, (width, height): (u32, u32), tile: Option<(u32, u32)>) -> bool {
        let Some((tile_width, tile_height)) = tile else {
            return true;
        };
        let longest = pixel_count(width.max(height), 2)
            .next_multiple_of(256)
            .min(8192);
        let pixel_bits = pixel_count(self.samples.into(), self.bits.into());
        let row_bytes = u64::from(tile_width).saturating_mul(pixel_bits).div_ceil(8);
        self.planes != PlanarConfiguration::Planar
            && tile_width.is_multiple_of(16)
            && tile_height.is_multiple_of(16)
            && u64::from(tile_width.max(tile_height)) <= longest
            && row_bytes.saturating_mul(tile_height.into()) <= 100_000_000
    }

    /// What makes a servable copy of a TIFF whose first image is such a one,
    /// of this `size`, in tiles of the sides `tile` where it is tiled at all.
    fn remedy(&self, size: (u32, u32), tile: Option<(u32, u32)>) -> Remedy {
        let told = |first, commands: Commands| Remedy {
            first,
            commands: Some(commands.on_a_tiff_in(self.compression)),
        };
        let Some(preparation) = self.preparation() else {
            return told(Some(MADE_PLAIN), Commands::direct(TIFF_INPUT));
        };
        let first = (!self.is_layout_read(size, tile)).then_some(STORED_PLAINLY);
        told(first, preparation.pyramid())
    }

    /// Whether a test shows that libvips decodes such an image, compressed as
    /// it is, where `further` samples to a pixel come after its colour.
    const fn is_decoded_by_vips(&self, further: u16) -> bool {
        use PhotometricInterpretation as Colour;
        // These give back the samples they were given.
        let is_lossless = matches!(
            self.compression,
            CompressionMethod::LZW
                | CompressionMethod::Deflate
                | CompressionMethod::OldDeflate
                | CompressionMethod::ZSTD
        );
        let is_fitting = match self.predictor {
            Predictor::None => true,
            Predictor::Horizontal => is_lossless && matches!(self.bits, 8 | 16),
            Predictor::FloatingPoint => is_lossless && matches!(self.format, SampleFormat::IEEEFP),
            _ => false,
        };
        let is_plain = matches!(
            self.compression,
            CompressionMethod::None | CompressionMethod::PackBits
        );
        let is_fax = matches!(self.compression, CompressionMethod::Fax4)
            && matches!(self.color, Colour::WhiteIsZero | Colour::BlackIsZero)
            && self.bits == 1;
        let is_jpeg = matches!(self.compression, CompressionMethod::ModernJPEG)
            && matches!(
                self.color,
                Colour::WhiteIsZero
                    | Colour::BlackIsZero
                    | Colour::RGB
                    | Colour::YCbCr
                    | Colour::CMYK
            )
            && self.bits == 8
            && further == 0;
        let is_webp = matches!(self.compression, CompressionMethod::WebP)
            && matches!(self.color, Colour::RGB)
            && self.bits == 8
            && further == 0;
        is_fitting && (is_lossless || is_plain || is_fax || is_jpeg || is_webp)
    }

    /// What `vips` does to such an image before it is made a pyramid, or
    /// `None` when no test shows that a copy made so has the right pixels.
    ///
    /// `vips tiffsave` alone keeps colour, alpha and further samples as they
    /// are, so the copy would be refused again. A step for what is not there
    /// does harm: `vips flatten` takes a colour from an image that has no
    /// alpha. And a step for what is not known to be there gives a copy of
    /// the wrong colours, and no word of it.
    fn preparation(&self) -> Option<Preparation> {
        use PhotometricInterpretation as Colour;
        let colours = self.colour_samples();
        let further = self.samples.checked_sub(colours)?;
        let is_alpha = matches!(self.extra.first(), Some(1 | 2));
        let kept = colours.saturating_add(is_alpha.into());
        let is_gray = matches!(self.color, Colour::WhiteIsZero | Colour::BlackIsZero);
        // libvips, read strictly, refuses a file that does not say what each
        // sample past the colour is. It takes an alpha that is not the first of
        // them for another thing.
        let is_stated = self.extra.len() == usize::from(further)
            && self
                .extra
                .iter()
                .skip(is_alpha.into())
                .all(|sample| *sample == 0);
        // It divides a colour that is multiplied by its alpha as it loads it.
        // Gray whose zero is white comes out white.
        let is_divided_wrong = self.extra.first() == Some(&1) && self.color == Colour::WhiteIsZero;
        // A step that changes the colours leaves the profile of the ones there
        // were, by which the copy would be converted again. Alpha is laid over
        // white in the colours that are stored.
        let is_lab = matches!(self.color, Colour::CIELab | Colour::IccLab);
        let is_mislabelled = self.has_profile && (is_alpha || is_lab);
        if !is_stated || is_divided_wrong || is_mislabelled || !self.is_decoded_by_vips(further) {
            return None;
        }
        let source = Preparation::of(TIFF_INPUT);
        match (self.color, self.format, self.bits) {
            // libvips takes any other luma and chroma for RGB.
            (Colour::YCbCr, SampleFormat::Uint, 8)
                if self.compression == CompressionMethod::ModernJPEG =>
            {
                Some(source)
            }
            (_, SampleFormat::Uint, 1 | 2 | 4) if is_gray && further == 0 => Some(source),
            (Colour::RGBPalette, SampleFormat::Uint, 1 | 2 | 4 | 8) if further == 0 => Some(source),
            (_, SampleFormat::Uint, 8 | 16) if is_gray || self.color == Colour::RGB => {
                let picture = source.keeping(kept, self.samples);
                Some(picture.over_white(is_alpha, self.bits))
            }
            // Inks laid over white are not of the colours that white paper
            // leaves them.
            (Colour::CMYK, SampleFormat::Uint, 8 | 16) if !is_alpha => {
                Some(source.keeping(kept, self.samples))
            }
            // libvips rounds samples of 8 or of 16 bits to other numbers as it
            // loads them, and their sRGB is not that of the colours stored.
            (Colour::CIELab, SampleFormat::IEEEFP, 32) if !is_alpha => {
                Some(source.keeping(kept, self.samples).into_srgb())
            }
            // Lightness is stored from 0 to 255 for 0 to 100, and the zero of
            // the other two at 128.
            (Colour::IccLab, SampleFormat::Uint, 8) if further == 0 => Some(
                source
                    .then(
                        "linear",
                        "lab.v",
                        &["\"0.392156862745 1 1\"", "\"0 -128 -128\""],
                    )
                    .then("copy", "labelled.v", &["--interpretation lab"])
                    .into_srgb(),
            ),
            _ => None,
        }
    }
}

/// What `vips` does to a master before it is made a pyramid.
struct Preparation {
    /// The name a command reads the master by.
    input: &'static str,
    /// The commands, the first of which reads the master.
    steps: Vec<String>,
    /// What reads the file the last of them writes, or the master where there
    /// is none.
    prepared: String,
}

impl Preparation {
    /// Nothing, for the master `input`.
    fn of(input: &'static str) -> Self {
        Self {
            input,
            steps: Vec::new(),
            prepared: strictly(input),
        }
    }

    /// After these steps, a `vips` operation from what the last one writes to
    /// `output`, with the `arguments` that follow the two.
    fn then(self, operation: &str, output: &str, arguments: &[&str]) -> Self {
        let Self {
            input,
            mut steps,
            prepared,
        } = self;
        let command = ["vips", operation, &prepared, output];
        steps.push([&command, arguments].concat().join(" "));
        Self {
            input,
            steps,
            prepared: output.to_owned(),
        }
    }

    /// The first `kept` of a pixel's `samples`, which are its colour and its
    /// alpha.
    fn keeping(self, kept: u16, samples: u16) -> Self {
        if samples > kept {
            let first = format!("0 --n {kept}");
            self.then("extract_band", "extract_band.v", &[&first])
        } else {
            self
        }
    }

    /// The colours as sRGB, at 8 bits.
    fn into_srgb(self) -> Self {
        self.then("colourspace", "colourspace.v", &["srgb"])
    }

    /// The high byte of each sample of 16 bits, which is what is served of it.
    fn high_bytes(self) -> Self {
        self.then("msb", "msb.v", &[])
    }

    /// The picture over white, where it has alpha, in samples of 8 or of 16
    /// `bits`, each rounded to the nearest: `vips flatten` rounds whole numbers
    /// down, and a 32-bit float does not hold the product of two of 16 bits.
    fn over_white(self, is_alpha: bool, bits: u16) -> Self {
        if !is_alpha {
            return self;
        }
        let (white, format) = if bits == 16 {
            (u16::MAX, "ushort")
        } else {
            (255, "uchar")
        };
        let background = format!("--background {white}");
        self.then("cast", "double.v", &["double"])
            .then("flatten", "flatten.v", &[&background])
            .then("round", "round.v", &["rint"])
            .then("cast", "whole.v", &[format])
    }

    /// These steps, and the pyramid.
    fn pyramid(self) -> Commands {
        Commands::pyramid(self.input, self.steps, &self.prepared)
    }
}

/// The layout that samples of a `model` are served in. No TIFF that is served
/// has alpha.
const fn layout_of(model: Model) -> Layout {
    match model {
        Model::Gray | Model::GrayAlpha => Layout::Gray8,
        Model::Rgb | Model::RgbAlpha | Model::Cmyk => Layout::Rgb8,
    }
}

/// The colour profile of the image the decoder points at, or `None` where it
/// has none.
///
/// One longer than the engine reads is not read past that, and one that the
/// file ends within is cut there: the engine then says what it lacks.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when the file cannot be read.
fn profile_of<R>(decoder: &mut Decoder<R>) -> Result<Option<Statement>, CodecError>
where
    R: Read + Seek,
{
    let mut tags = decoder.image_ifd();
    let Some(entry) = tags.find_entry(Tag::IccProfile) else {
        return Ok(None);
    };
    let held = entry
        .count()
        .to_usize()
        .map_or(profile_limit(), |count| count.min(profile_limit()));
    let mut bytes = vec![0; held];
    let read = tags.find_tag_bytes(Tag::IccProfile, &mut bytes, 0);
    match read {
        Ok(_) => {}
        // The file ends before the profile does.
        Err(tiff::TiffError::IoError(err)) if err.kind() != io::ErrorKind::UnexpectedEof => {
            return Err(CodecError::corrupt(format!(
                "cannot read the profile: {err}"
            )));
        }
        Err(_) => bytes.clear(),
    }
    Ok(Some(Statement::Profile(bytes.into())))
}

/// How the image the decoder points at, IFD number `ifd`, is to be decoded.
/// `remedy` is a refusal's: the first image's, which is the one vips reads. The
/// engine converts its samples by the profile beside it.
///
/// # Errors
///
/// [`CodecError::Unsupported`] when its samples are not in the matrix, it is
/// not tiled, or its tiles are stored in a way that is not read.
/// [`CodecError::Corrupt`] when a tag is malformed.
fn tiling_of<R>(
    decoder: &mut Decoder<R>,
    ifd: usize,
    stored: &Stored,
    remedy: &Remedy,
    (limits, (engine, profile)): (&Limits, (&Engine, Option<&Statement>)),
) -> Result<Tiling, CodecError>
where
    R: Read + Seek,
{
    let refused = |what: fmt::Arguments<'_>| CodecError::Unsupported {
        what: format!("IFD {ifd} {what}"),
        remedy: remedy.clone(),
    };
    let tile = tile_sides(decoder.chunk_dimensions())?;
    let model = match (stored.format, decoder.colortype().ok(), stored.planes) {
        (SampleFormat::Uint, Some(ColorType::Gray(8 | 16)), _) => Some(Model::Gray),
        (SampleFormat::Uint, Some(ColorType::RGB(8 | 16)), _)
        | (SampleFormat::Uint, Some(ColorType::YCbCr(8)), PlanarConfiguration::Chunky) => {
            Some(Model::Rgb)
        }
        (SampleFormat::Uint, Some(ColorType::CMYK(8 | 16)), _) => Some(Model::Cmyk),
        _ => None,
    };
    let Some(model) = model else {
        return Err(refused(format_args!(
            "is {:?}, {}\u{d7}{}-bit ({:?}, {:?}), where 8-bit and 16-bit gray, RGB and CMYK are \
            served",
            stored.color, stored.samples, stored.bits, stored.format, stored.planes
        )));
    };
    let packing = if stored.color == PhotometricInterpretation::YCbCr {
        Packing::YCbCr
    } else if model != Model::Gray && stored.planes == PlanarConfiguration::Planar {
        let (width, height) = decoder.dimensions()?;
        let across = Scale::one_to(tile.0).up(width);
        Packing::Planes(across.saturating_mul(Scale::one_to(tile.1).up(height)))
    } else {
        // One plane is the same either way.
        Packing::Pixels
    };
    let compression = stored.compression;
    // Whether the crate can lay these samples out at all: it cannot where
    // chroma is subsampled outside a JPEG.
    decoder.image_chunk_buffer_layout(0)?;
    if decoder.get_chunk_type() != ChunkType::Tile {
        return Err(refused(format_args!("is not tiled")));
    }
    if !is_read(compression) {
        return Err(refused(format_args!(
            "is compressed with {compression:?}, which is not read"
        )));
    }
    let jpegs = if compression == CompressionMethod::ModernJPEG {
        extents_of(decoder)?
    } else {
        Arc::default()
    };
    // A tile of one plane is laid out as gray is.
    let held = match packing {
        Packing::Planes(_) => Model::Gray,
        Packing::Pixels | Packing::YCbCr => model,
    };
    let (depth, sample_bytes) = if stored.bits > 8 {
        (Depth::Sixteen, 2)
    } else {
        (Depth::Eight, 1)
    };
    let tiling = Tiling {
        tile,
        packing,
        colour: engine.conversion(profile.cloned(), model, depth),
        row_bytes: Layout::Gray8
            .run_len(tile.0.get())
            .saturating_mul(held.samples().into())
            .saturating_mul(sample_bytes),
        jpegs,
    };
    if let Some(fault) = fault_of_the_decoder(decoder, stored, &tiling, limits) {
        return Err(refused(format_args!("{fault}")));
    }
    Ok(tiling)
}

/// Where each tile of the image the decoder points at starts, and its length:
/// both in bytes, and in the order the file numbers them.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when a tag is malformed.
fn extents_of<R>(decoder: &mut Decoder<R>) -> Result<Arc<[(u64, u64)]>, CodecError>
where
    R: Read + Seek,
{
    let starts = decoder.get_tag_u64_vec(Tag::TileOffsets)?;
    let lengths = decoder.get_tag_u64_vec(Tag::TileByteCounts)?;
    Ok(starts.into_iter().zip(lengths).collect())
}

/// The `length` bytes of `file` from `start`, or those of them it has.
///
/// They are asked for at once: a store of objects is then sent one request, and
/// what the decoder reads of them again is in the cache.
///
/// # Errors
///
/// The file cannot be read.
fn read_extent<R>(file: &mut R, (start, length): (u64, u64)) -> io::Result<Vec<u8>>
where
    R: Read + Seek,
{
    let held = file.seek(SeekFrom::End(0))?.saturating_sub(start);
    let size = usize::try_from(length.min(held)).map_err(io::Error::other)?;
    let mut bytes = vec![0; size];
    file.seek(SeekFrom::Start(start))?;
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Why a JPEG with this frame header, its marker and the bits to a sample, may
/// not be a tile of a TIFF, or `None` where it may.
fn fault_of_a_tiles_frame((marker, bits): (u8, u8)) -> Option<String> {
    match marker {
        // The decoder reads one, but neither libjpeg-turbo nor libvips does:
        // nothing says that its pixels are right.
        0xCB => Some("lossless JPEG in arithmetic coding".to_owned()),
        0xC5..=0xC7 | 0xCD..=0xCF | 0xDE => Some("hierarchical JPEG".to_owned()),
        _ => (bits > 8).then(|| format!("JPEG of {bits}-bit samples")),
    }
}

/// The marker of the frame header of a `jpeg`, and the bits to a sample it
/// gives (ITU-T T.81, B.2.2), or `None` where it ends before it has one. A
/// hierarchical one has a header for all its frames before them (B.3.2), of the
/// same form, and it is that one.
fn frame_header(jpeg: &[u8]) -> Option<(u8, u8)> {
    let mut rest = jpeg;
    loop {
        let (&[first, marker, high, low], body) = rest.split_first_chunk()?;
        let next = match (first, marker) {
            (0xFF, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF | 0xDE) => {
                return Some((marker, *body.first()?));
            }
            // The start marker is alone.
            (0xFF, 0xD8) => 2,
            // A segment's length counts itself, and not its marker.
            (0xFF, 0x01..=0xFE) => usize::from(u16::from_be_bytes([high, low])).saturating_add(2),
            // A byte between segments, which the decoder reads past too.
            _ => 1,
        };
        rest = rest.get(next..)?;
    }
}

/// What the image has that tiff 0.11.3 cannot be relied on to read, though
/// its layout is in the matrix, or `None`.
///
/// Every such condition is here, and each goes when a release of the crate
/// reads such a tile right.
fn fault_of_the_decoder<R>(
    decoder: &Decoder<R>,
    stored: &Stored,
    tiling: &Tiling,
    limits: &Limits,
) -> Option<String>
where
    R: Read + Seek,
{
    // The decoder drops an extra sample as it reads a chunky tile
    // (`decoder/image.rs`, the last branch of `expand_chunk`).
    if stored.planes == PlanarConfiguration::Chunky && stored.samples > stored.colour_samples() {
        let has = format!(
            "has {} samples to a pixel of {:?}",
            stored.samples, stored.color
        );
        // It does so before it undoes the predictor, and then undoes it with
        // the stride of all the samples: the pixels come out wrong.
        if stored.predictor != Predictor::None {
            return Some(format!("{has}, stored with a predictor, which is not read"));
        }
        // It does so a row at a time, whatever width is asked for, and LZW
        // read so takes some sound tiles for cut short (image-rs/image-tiff
        // issue 395).
        if stored.compression == CompressionMethod::LZW {
            return Some(format!("{has}, compressed with LZW, which is not read"));
        }
    }
    // It refuses to decode a chunk past its limit. The rows are its own
    // count: it clips the image's bottom edge in the first plane alone.
    let largest = match tiling.packing {
        Packing::Planes(apart) => apart,
        Packing::Pixels | Packing::YCbCr => 0,
    };
    let (_, rows) = decoder.chunk_data_dimensions(largest);
    let bytes = rows
        .to_usize()
        .unwrap_or(usize::MAX)
        .saturating_mul(tiling.row_bytes);
    let limit = limits.decoding_buffer_size;
    if bytes > limit {
        return Some(format!(
            "has tiles of {}\u{d7}{} pixels, {bytes} bytes to decode, past the limit of {limit}",
            tiling.tile.0, tiling.tile.1
        ));
    }
    None
}

/// Whether the tiff crate decompresses 8-bit and 16-bit samples stored so,
/// with the features it is built with here.
const fn is_read(compression: CompressionMethod) -> bool {
    matches!(
        compression,
        CompressionMethod::None
            | CompressionMethod::LZW
            | CompressionMethod::Deflate
            | CompressionMethod::OldDeflate
            | CompressionMethod::PackBits
            | CompressionMethod::ModernJPEG
    )
}

/// A tile's `width` and `height`, neither of them zero.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when one is.
fn tile_sides((width, height): (u32, u32)) -> Result<(NonZeroU32, NonZeroU32), CodecError> {
    NonZeroU32::new(width)
        .zip(NonZeroU32::new(height))
        .ok_or_else(|| CodecError::corrupt("level has empty tiles"))
}

/// Whether the file marks the image the decoder points at as a
/// reduced-resolution version of another: bit 0 of `NewSubfileType`
/// (TIFF 6.0, page 36).
///
/// # Errors
///
/// [`CodecError::Corrupt`] when the tag does not hold a number.
fn is_marked_reduced<R>(decoder: &mut Decoder<R>) -> Result<bool, CodecError>
where
    R: Read + Seek,
{
    let kind: Option<u32> = decoder.find_tag_unsigned(Tag::NewSubfileType)?;
    Ok(kind.is_some_and(|bits| bits & 1 == 1))
}

/// The RGB of one Y′CbCr pixel: ITU-T T.871 (JFIF), full-range BT.601, by
/// libjpeg's weights (`jdcolor.c`).
///
/// Chroma is stored with 128 as its zero. The weights are 1.402, 0.344136,
/// 0.714136 and 1.772 as counts of 1/65536.
fn rgb_of([luma, blue_chroma, red_chroma]: [u8; 3]) -> [u8; 3] {
    let [cb, cr] = [blue_chroma, red_chroma].map(|chroma| i32::from(chroma).saturating_sub(128));
    let red = cr.saturating_mul(91_881);
    let green = cb
        .saturating_mul(-22_554)
        .saturating_add(cr.saturating_mul(-46_802));
    let blue = cb.saturating_mul(116_130);
    [red, green, blue].map(|weighted| {
        // Half of one more, so that the shift rounds to nearest.
        let offset = weighted.saturating_add(0x8000) >> 16_i32;
        let value = i32::from(luma).saturating_add(offset);
        u8::try_from(value.max(0_i32)).unwrap_or(255)
    })
}

/// Interleaved Y′CbCr samples as RGB. They are of 8 bits, or their image was
/// refused.
///
/// For JPEG-compressed tiles the tiff crate keeps the JPEG decoder's *input*
/// colorspace, so a chunk holds interleaved, already-upsampled Y′CbCr and
/// the conversion is ours. SPIKE 1 caught exactly this: treating these
/// samples as RGB produced a mean channel error of 89/255 against the
/// libjpeg golden.
fn rgb_from_ycbcr(mut samples: Samples) -> Samples {
    if let Samples::Eight(stored) = &mut samples {
        for pixel in stored.as_chunks_mut::<3>().0 {
            *pixel = rgb_of(*pixel);
        }
    }
    samples
}

/// A decoded chunk's samples.
///
/// # Errors
///
/// [`CodecError::Corrupt`] for samples of a depth that opening refuses.
fn samples_of(chunk: DecodingResult) -> Result<Samples, CodecError> {
    if let DecodingResult::U16(samples) = chunk {
        return Ok(Samples::Sixteen(samples));
    }
    let DecodingResult::U8(samples) = chunk else {
        return Err(CodecError::corrupt(OTHER_DEPTH));
    };
    Ok(Samples::Eight(samples))
}

/// The planes of one tile as pixels.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when they are not all of one depth.
fn interleaved(planes: Vec<Samples>) -> Result<Samples, CodecError> {
    let (mut of_8_bits, mut of_16_bits) = (Vec::new(), Vec::new());
    for plane in planes {
        match plane {
            Samples::Eight(samples) => of_8_bits.push(samples),
            Samples::Sixteen(samples) => of_16_bits.push(samples),
        }
    }
    match (of_8_bits.as_slice(), of_16_bits.as_slice()) {
        (planes, []) => Ok(Samples::Eight(woven(planes))),
        ([], planes) => Ok(Samples::Sixteen(woven(planes))),
        _ => Err(CodecError::corrupt(OTHER_DEPTH)),
    }
}

/// The samples of `planes`, one of each in turn, as many as the shortest has:
/// at the image's bottom edge the tiff crate clips some planes and leaves
/// others their padding.
fn woven<S>(planes: &[Vec<S>]) -> Vec<S>
where
    S: Copy + Default,
{
    let pixels = planes.iter().map(Vec::len).min().unwrap_or(0);
    let mut made = vec![S::default(); pixels.saturating_mul(planes.len())];
    for (place, plane) in planes.iter().enumerate() {
        let places = made.iter_mut().skip(place).step_by(planes.len());
        for (sample, stored) in places.zip(plane) {
            *sample = *stored;
        }
    }
    made
}

impl<R: Read + Seek + Send> Master for TiffPyramid<R> {
    #[inline]
    fn kind(&self) -> MasterKind {
        MasterKind::Tiff
    }

    #[inline]
    fn advisories(&self) -> Vec<Advice> {
        let base = self.tilings.first();
        let mut advice: Vec<_> = base
            .and_then(|tiling| unread_colour(&tiling.colour))
            .into_iter()
            .chain(advice_on_orientation(&self.orientation))
            .collect();
        if self.ladder.is_large_with_one_level() {
            advice.push(Advice {
                what: "large TIFF with one level: zoomed-out requests decode every tile they \
                    cover"
                    .to_owned(),
                remedy: self.remedy.clone(),
            });
        }
        advice
    }

    #[inline]
    fn colour(&self) -> Option<&str> {
        self.tilings.first()?.colour.followed()
    }

    /// No-op: the TIFF decoder has no internal thread pool to gate.
    #[inline]
    fn set_internal_parallelism(&mut self, _allow: bool) {}

    #[inline]
    fn dimensions(&self) -> (NonZeroU32, NonZeroU32) {
        self.ladder.size
    }

    #[inline]
    fn layout(&self) -> Layout {
        self.layout
    }

    /// The info.json ingredients derived from the actual pyramid: tile
    /// size with the real scale factors, and one `sizes` entry per level
    /// (ascending), so viewers request only natively-cheap tiles.
    #[inline]
    fn describe(&self) -> ImageDescription {
        let tile = self.tilings.first().map(|tiling| tiling.tile);
        self.ladder
            .describe(tile.map(|(width, height)| (width.get(), height.get())))
    }

    #[inline]
    fn decode_crop(
        &mut self,
        crop: CropRect,
        output: (NonZeroU32, NonZeroU32),
    ) -> Result<Raster, CodecError> {
        let (ifd, region) = self.ladder.choose(crop, output);
        self.decode_region(ifd, region.x, region.y, region.width, region.height)
    }
}

#[cfg(test)]
pub(crate) mod tests;
