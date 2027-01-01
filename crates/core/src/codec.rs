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
//! Formats: TIFF, in tiles or in strips (this file), JP2/HTJ2K ([`jp2`]), JPEG
//! XL ([`jxl`]), and those decoded whole, plain JPEG, PNG, GIF, WebP, BMP and
//! PNM ([`simple`]).

pub mod jp2;
pub mod jxl;
pub mod simple;

extern crate alloc;

use alloc::sync::Arc;
use core::{
    error::Error,
    fmt, iter,
    num::{NonZeroU32, NonZeroU64, NonZeroUsize},
    ops::{Range, RangeInclusive},
};
use std::{
    collections::HashSet,
    io::{self, Read, Seek, SeekFrom},
};

use num_traits::cast::ToPrimitive as _;
use strum::VariantArray;
use tiff::{
    ColorType, TiffError, TiffFormatError, TiffResult,
    decoder::ChunkType,
    decoder::{Decoder, DecodingResult, Limits},
    tags::{
        CompressionMethod, PhotometricInterpretation, PlanarConfiguration, Predictor, SampleFormat,
        Tag, Type,
    },
};

use crate::{
    colour::{Conversion, Depth, Engine, Model, OTHER_DEPTH, Samples, Statement, profile_limit},
    eval::CropRect,
    image::{AlphaRaster, CopyRect, Layout, Raster, RasterError, pixel_count},
    info::{ImageDescription, SizeEntry, TileSet},
};

/// The most pixels of a master that is decoded whole (one of [`simple`]),
/// unless an operator says otherwise: 268 million, under a gigabyte of RGB.
///
/// Region-decoded masters (TIFF, tiled JP2) are not bounded by it: a TIFF has a
/// limit for each tile or strip of its own.
///
/// Found by fuzzing: a 12-byte PNG header claiming 512×16777335 drove a
/// 25 GB allocation before any pixel arrived.
#[expect(
    clippy::decimal_literal_representation,
    reason = "clippy suggests 0x1000_0000. The doc comment above \
              says \"268 million\" and the fuzzing record says \
              512x16777335 — this constant is read against decimal pixel \
              counts, and hex would hide the one property a reader checks \
              it for. Being a round power of two is a coincidence of the \
              ceiling, not its meaning."
)]
#[expect(
    clippy::expect_used,
    reason = "evaluated at compile time: a zero here does not build."
)]
pub const DEFAULT_MAX_DECODE_PIXELS: NonZeroU64 = NonZeroU64::new(268_435_456).expect("not zero");

/// Reject declared dimensions of more pixels than `ceiling`, before anything is
/// allocated.
///
/// # Errors
///
/// [`CodecError::LimitExceeded`] with the `remedy` of the master.
fn guard_resident_pixels(
    (width, height): (u32, u32),
    ceiling: NonZeroU64,
    remedy: &Remedy,
) -> Result<(), CodecError> {
    if pixel_count(width, height) > ceiling.get() {
        return Err(CodecError::LimitExceeded {
            what: format!(
                "{width}×{height} exceeds the whole-decode ceiling of {ceiling} \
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
    #[must_use = "this only reads the number, and has no other effect"]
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

/// The page of a TIFF that `pyramid` is, as it is viewed by what its own image
/// states.
fn viewed_pyramid<R>(pyramid: TiffPyramid<R>) -> Box<dyn Master>
where
    R: Read + Seek + Send + 'static,
{
    let stated = pyramid.orientation.clone();
    as_viewed(Box::new(pyramid), &stated)
}

/// Whether a file that starts so is a TIFF.
fn is_a_tiff(magic: &[u8]) -> bool {
    Notation::of(magic).is_some()
}

/// The first bytes of a master, enough to tell its kind, and the reader back
/// at its start.
///
/// # Errors
///
/// [`CodecError::Corrupt`] where the master cannot be read.
fn magic_of<R>(reader: &mut R) -> Result<Vec<u8>, CodecError>
where
    R: Read + Seek,
{
    let mut magic = Vec::with_capacity(12);
    Read::take(&mut *reader, 12)
        .read_to_end(&mut magic)
        .map_err(|err| CodecError::corrupt(format!("cannot read file header: {err}")))?;
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|err| CodecError::corrupt(format!("cannot rewind: {err}")))?;
    Ok(magic)
}

/// How many pages a master has, and the reader back at its start. A TIFF has
/// one for each image that is not marked as a reduced version of another; a
/// master of any other kind has one.
///
/// Nothing is read of a page but its directories, so one that is not served is
/// counted as any other.
///
/// # Errors
///
/// [`CodecError::Corrupt`] where the master cannot be read, or its chain of
/// directories is malformed.
#[inline]
pub fn count_pages<R>(reader: &mut R) -> Result<NonZeroU32, CodecError>
where
    R: Read + Seek,
{
    if !is_a_tiff(&magic_of(reader)?) {
        return Ok(NonZeroU32::MIN);
    }
    let mut chain = Chain::of(reader)?;
    chain.next_page(reader)?;
    let mut count = NonZeroU32::MIN;
    while chain.next_page(reader)?.is_some() {
        count = count.saturating_add(1);
    }
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|err| CodecError::corrupt(format!("cannot rewind: {err}")))?;
    Ok(count)
}

/// Open one page of a master of several, by its number.
///
/// # Errors
///
/// [`CodecError::NoSuchPage`] where the master has fewer pages, or has one: a
/// page is then named by its file alone. Otherwise as [`open_master`].
#[inline]
pub fn open_page<R>(
    mut reader: R,
    page: NonZeroU32,
    engine: &Engine,
) -> Result<Box<dyn Master>, CodecError>
where
    R: Read + Seek + Send + 'static,
{
    if !is_a_tiff(&magic_of(&mut reader)?) {
        return Err(CodecError::NoSuchPage);
    }
    TiffPyramid::open_page(reader, page, engine).map(viewed_pyramid)
}

/// The kind that a master is taken for by its first bytes, and the reader back
/// at its start. `None` where they are no supported kind's.
///
/// [`open_master`] chooses a decoder by it, and nothing else of the file is
/// read. So a file that is taken for a kind may still be refused as one, and an
/// HTJ2K codestream, which only its own header tells from a classic one, is
/// taken for the classic kind in the same wrapping: one decoder reads both, and
/// [`Master::kind`] tells them apart.
///
/// # Errors
///
/// [`CodecError::Corrupt`] where the master cannot be read.
#[inline]
pub fn kind_by_signature<R>(reader: &mut R) -> Result<Option<MasterKind>, CodecError>
where
    R: Read + Seek,
{
    let magic = magic_of(reader)?;
    Ok(Some(match *magic.as_slice() {
        _ if is_a_tiff(&magic) => MasterKind::Tiff,
        _ if magic.get(4..) == Some(b"jP  \r\n\x87\n".as_slice()) => MasterKind::Jp2,
        [0xFF, 0x4F, 0xFF, 0x51, ..] => MasterKind::Jpeg2000Codestream,
        [0xFF, 0xD8, ..] => MasterKind::Jpeg,
        [0x89, b'P', b'N', b'G', ..] => MasterKind::Png,
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => MasterKind::Gif,
        [b'B', b'M', ..] => MasterKind::Bmp,
        [b'P', b'5' | b'6', ..] => MasterKind::Pnm,
        _ if magic.starts_with(b"RIFF") && magic.ends_with(b"WEBP") => MasterKind::Webp,
        // A bare codestream.
        [0xFF, 0x0A, ..] => MasterKind::JpegXl,
        // The box that a file in boxes starts with.
        _ if magic.starts_with(b"\0\0\0\x0CJXL \r\n\x87\n") => MasterKind::JpegXl,
        _ => return Ok(None),
    }))
}

/// Sniff the container format and open the right decoder.
///
/// Of a master of several pages it is the first, and [`open_page`] opens any.
/// Where the file says that its picture is stored turned, the master is the
/// picture as viewed.
///
/// A TIFF is read as it is decoded, only where a request needs it. A master of
/// any other kind is read whole here, in one read: their decoders are given
/// `&[u8]`, the design spec's acknowledged model for JP2. A file of no
/// supported kind is read no further than its first bytes.
///
/// `ceiling` is the most pixels a master may have that is decoded whole, one of
/// [`simple`]. A decode of a JPEG XL holds no more memory than such a master
/// takes. Any other is decoded by region, and has none.
///
/// `engine` makes what converts the master's samples to sRGB, where the file
/// says what its colours are.
///
/// # Errors
///
/// [`CodecError::Unsupported`] with an actionable message for anything
/// outside the supported matrix; [`CodecError::Corrupt`] where the master
/// cannot be read, or is malformed; [`CodecError::LimitExceeded`] where it is
/// past `ceiling`.
#[inline]
pub fn open_master<R>(
    mut reader: R,
    ceiling: NonZeroU64,
    engine: &Engine,
) -> Result<Box<dyn Master>, CodecError>
where
    R: Read + Seek + Send + 'static,
{
    let open = match kind_by_signature(&mut reader)? {
        Some(MasterKind::Tiff) => return TiffPyramid::open(reader, engine).map(viewed_pyramid),
        Some(
            MasterKind::Jp2
            | MasterKind::Jph
            | MasterKind::Jpeg2000Codestream
            | MasterKind::Htj2kCodestream,
        ) => return Ok(Box::new(jp2::Jp2Master::new(read_whole(reader)?, engine)?)),
        Some(MasterKind::JpegXl) => {
            return Ok(Box::new(jxl::JxlMaster::new(
                read_whole(reader)?,
                ceiling,
                engine,
            )?));
        }
        Some(MasterKind::Jpeg) => simple::SimpleMaster::from_jpeg,
        Some(MasterKind::Png) => simple::SimpleMaster::from_png,
        Some(MasterKind::Gif) => simple::SimpleMaster::from_gif,
        Some(MasterKind::Webp) => simple::SimpleMaster::from_webp,
        Some(MasterKind::Bmp) => simple::SimpleMaster::from_bmp,
        Some(MasterKind::Pnm) => simple::SimpleMaster::from_pnm,
        None => return Err(unrecognized()),
    };
    let master = open(read_whole(reader)?, ceiling, engine)?;
    let stated = master.stated_orientation().clone();
    Ok(as_viewed(Box::new(master), &stated))
}

/// The refusal of a file of no supported kind.
fn unrecognized() -> CodecError {
    let supported: Vec<_> = MasterKind::VARIANTS
        .iter()
        .map(ToString::to_string)
        .collect();
    outside_the_matrix(
        format_args!(
            "unrecognized master format (supported: {})",
            supported.join(", ")
        ),
        "in",
    )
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

    /// This one, of the image numbered `ifd` in a TIFF. `vips` reads the first
    /// unless it is told another, which it counts as the file does.
    fn of_the_image(self, ifd: usize) -> Self {
        let Self { first, commands } = self;
        Self {
            first,
            commands: commands.map(|given| given.of_the_image(ifd)),
        }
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
    /// for it do not run every command, or not on every master, and no one way
    /// to join commands is read by `cmd` and by every PowerShell.
    fn told(&self, is_windows: bool) -> String {
        let words = self.first.unwrap_or_default();
        let Some(commands) = &self.commands else {
            return words.to_owned();
        };
        let (saved, build) = match commands.windows {
            WindowsBuild::All if is_windows && commands.in_order.len() > 1 => {
                ("", NEED_THE_ALL_BUILD)
            }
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
        let starts_in_words = is_windows
            && matches!(
                commands.in_order.first(),
                Some(Step::Line { line: _, does: _ })
            );
        let lead = if starts_in_words {
            ""
        } else {
            "convert with: "
        };
        let steps = commands.in_order.iter();
        let in_order: Vec<_> = steps.map(|step| step.told(is_windows)).collect();
        let joined = in_order.join(if is_windows { ", then: " } else { " && " });
        format!("{before}{lead}{joined}{build}")
    }
}

impl fmt::Display for Remedy {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.told(cfg!(windows)))
    }
}

/// What follows a command that libvips' `web` build for Windows does not run.
const NEEDS_THE_ALL_BUILD: &str = " \u{2014} this command needs libvips' `all` build";

/// The same after several, the first of which that build does not run.
const NEED_THE_ALL_BUILD: &str = " \u{2014} these commands need libvips' `all` build";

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

/// One command of those that make a copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    /// The name of a program, and its arguments, each as the program is given
    /// it: none has quotes for a shell.
    Program(&'static str, Vec<String>),
    /// A line that is no program with its arguments, and that only a POSIX
    /// shell runs.
    Line {
        /// The line, as that shell reads it.
        line: String,
        /// What it does, in the words that tell an operator to do it where
        /// there is no such shell.
        does: &'static str,
    },
}

impl Step {
    /// The `program` with these `arguments`.
    pub(crate) fn program(program: &'static str, arguments: &[&str]) -> Self {
        let owned = arguments.iter().copied().map(str::to_owned);
        Self::Program(program, owned.collect())
    }

    /// What a server says of it, on Windows where `is_windows`: no shell of
    /// that runs a line for a POSIX shell.
    fn told(&self, is_windows: bool) -> String {
        match self {
            Self::Line { does, line: _ } if is_windows => (*does).to_owned(),
            Self::Line { line: _, does: _ } | Self::Program(..) => self.to_string(),
        }
    }
}

/// The command as an operator types it. An argument is in double quotes where a
/// shell may read a character of it as its own. None holds a double quote, a
/// backslash, `$`, a backtick or `%`, so `sh`, `cmd` and PowerShell read the
/// quoted form alike.
impl fmt::Display for Step {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (program, arguments) = match self {
            Self::Line { line, does: _ } => return f.write_str(line),
            Self::Program(program, arguments) => (program, arguments),
        };
        f.write_str(program)?;
        for argument in arguments {
            let is_plain = argument
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-=/:".contains(&byte));
            if is_plain {
                write!(f, " {argument}")?;
            } else {
                write!(f, " \"{argument}\"")?;
            }
        }
        Ok(())
    }
}

/// Commands to run in a directory that holds the master, which make its copy
/// beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Commands {
    /// The file the first command reads: the master, under the extension of
    /// its format.
    input: &'static str,
    /// The commands, the first to run first. There is always one.
    in_order: Vec<Step>,
    /// The file the last command writes: the copy.
    output: &'static str,
    /// Which of libvips' builds for Windows run them.
    windows: WindowsBuild,
}

impl Commands {
    /// The commands `steps`, and then the one that writes the copy.
    fn new(input: &'static str, mut steps: Vec<Step>, last: Step, output: &'static str) -> Self {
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
    fn pyramid(input: &'static str, steps: Vec<Step>, prepared: &str) -> Self {
        let output = "out.tif";
        let last = Step::program(
            "vips",
            &[
                "tiffsave",
                prepared,
                output,
                "--tile",
                "--pyramid",
                "--compression",
                "deflate",
            ],
        );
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

    /// These commands, on the image numbered `ifd` of the master they read.
    fn of_the_image(mut self, ifd: usize) -> Self {
        if ifd == 0 {
            return self;
        }
        let first = strictly(self.input);
        let other = format!("{}[fail_on=warning,page={ifd}]", self.input);
        for step in &mut self.in_order {
            if let Step::Program(_, arguments) = step {
                for argument in arguments.iter_mut().filter(|argument| **argument == first) {
                    argument.clone_from(&other);
                }
            }
        }
        self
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
    format!("{input}[fail_on=warning]")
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
    /// The master has no page of the number asked for. It is the request that
    /// names nothing, and nothing is wrong with the master.
    NoSuchPage,
    /// Pixel bookkeeping failed (internal bug).
    Raster(RasterError),
}

impl CodecError {
    /// A malformed master that no command mends, for `what` is wrong with it.
    #[inline]
    #[must_use = "this only makes the error: the master is refused where it is returned"]
    pub fn corrupt<W>(what: W) -> Self
    where
        W: Into<String>,
    {
        Self::Corrupt {
            what: what.into(),
            remedy: None,
        }
    }

    /// This one, whose commands copy the image numbered `ifd` of a TIFF.
    fn of_the_image(self, ifd: usize) -> Self {
        match self {
            Self::Unsupported { what, remedy } => Self::Unsupported {
                what,
                remedy: remedy.of_the_image(ifd),
            },
            Self::Corrupt { what, remedy } => Self::Corrupt {
                what,
                remedy: remedy.map(|told| told.of_the_image(ifd)),
            },
            Self::LimitExceeded { what, remedy } => Self::LimitExceeded {
                what,
                remedy: remedy.of_the_image(ifd),
            },
            other @ (Self::NoSuchPage | Self::Raster(_)) => other,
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
            Self::NoSuchPage => f.write_str("the master has no such page"),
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

impl From<TiffError> for CodecError {
    #[inline]
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "matches an upstream `#[non_exhaustive]` enum, so the wildcard \
              is REQUIRED rather than chosen — measured: deleting it \
              gives `error[E0004]: non-exhaustive patterns: `_` not \
              covered`. The lint asks for something the compiler refuses."
    )]
    fn from(err: TiffError) -> Self {
        match err {
            TiffError::UnsupportedError(inner) => outside_the_matrix(inner, TIFF_INPUT),
            // Old-style JPEG may have an image in neither.
            TiffError::FormatError(TiffFormatError::StripTileTagConflict) => outside_the_matrix(
                "a TIFF whose image is not in strips alone or in tiles alone",
                TIFF_INPUT,
            ),
            other => Self::corrupt(other.to_string()),
        }
    }
}

/// How the chunks of one image of a TIFF, its tiles or its strips, hold its
/// pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Packing {
    /// A chunk holds eight pixels of gray to a byte, the first in its highest
    /// bit, and each of its rows starts a byte.
    Bits,
    /// A chunk holds each pixel's samples together, as a raster does.
    Pixels,
    /// A chunk holds each pixel's luma and its two chroma samples together.
    YCbCr,
    /// Each of a pixel's samples has a chunk of its own, numbered this many
    /// apart.
    Planes(u32),
}

/// What the sample after a pixel's colour is, where the file says that it is
/// alpha (`ExtraSamples`; TIFF 6.0, page 31).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Alpha {
    /// The colour is stored multiplied by it.
    Associated,
    /// The colour is stored as it is.
    Unassociated,
}

/// What it takes to decode one image of a TIFF, settled when it is opened.
#[derive(Debug, Clone)]
struct Tiling {
    /// Whether the chunks are tiles, or strips.
    kind: ChunkType,
    /// A chunk's width and height. A strip is as wide as the image.
    chunk: (NonZeroU32, NonZeroU32),
    /// How the chunks hold the pixels.
    packing: Packing,
    /// What the file says the samples of a pixel are.
    stated: PhotometricInterpretation,
    /// How the samples of a colour become sRGB.
    colour: Conversion,
    /// The alpha after each colour.
    alpha: Option<Alpha>,
    /// Bytes in one row of a whole chunk, as the decoder writes it.
    row_bytes: usize,
    /// Where each chunk is in the file, as [`extents_of`] has it, where they
    /// are JPEGs or `WebP`s: each is asked for its frame before it is decoded. Of
    /// chunks compressed otherwise it holds none.
    framed: Arc<[(u64, u64)]>,
}

/// An opened TIFF master, in tiles or in strips, with its reduced levels.
pub struct TiffPyramid<R: Read + Seek> {
    /// The open TIFF reader, which takes the page for the whole file and
    /// points at the image `current_ifd`.
    decoder: Decoder<AtPage<R>>,
    /// What the reader is held to.
    limits: Limits,
    /// The number, in the file, of the IFD that holds the page's own image,
    /// which is the first of the levels. Each level after it is in the IFD
    /// after.
    first_ifd: usize,
    /// The levels.
    ladder: Ladder,
    /// The layout of the pixels, the page's own image's: every level has it.
    layout: Layout,
    /// How each level is stored, in the ladder's order.
    tilings: Vec<Tiling>,
    /// What makes a pyramid of the page's own image, worded as of the first
    /// image of the file.
    remedy: Remedy,
    /// What the page's own image says of the way up it is stored. Every level is
    /// the same picture, so none is asked.
    orientation: StatedOrientation,
    /// The number, in the file, of the IFD the decoder points at, to avoid
    /// useless seeks.
    current_ifd: usize,
}

impl<R: Read + Seek> fmt::Debug for TiffPyramid<R> {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TiffPyramid")
            .field("first_ifd", &self.first_ifd)
            .field("ladder", &self.ladder)
            .field("layout", &self.layout)
            .field("tilings", &self.tilings)
            .field("current_ifd", &self.current_ifd)
            .finish_non_exhaustive()
    }
}

impl<R: Read + Seek> TiffPyramid<R> {
    /// Open the first page of a TIFF: state its levels, and how each is stored.
    /// `engine` makes what converts their samples, by the profile of the page's
    /// own image: a page is one picture.
    ///
    /// The pages after it are not read, beyond the mark that says the next one
    /// begins.
    ///
    /// # Errors
    ///
    /// [`CodecError::Unsupported`] for masters outside the supported
    /// matrix (of other samples than 1-bit gray and 8-bit or 16-bit gray, RGB
    /// and CMYK, with alpha or not, or holding an image marked as a level
    /// that is none);
    /// [`CodecError::Corrupt`] for malformed files.
    #[inline]
    pub fn open(mut reader: R, engine: &Engine) -> Result<Self, CodecError> {
        let mut chain = Chain::of(&mut reader)?;
        let page = chain.next_page(&mut reader)?;
        Self::open_from(reader, chain, page, engine)
    }

    /// Open one page of a TIFF of several, by its number. Of the pages before
    /// it, their directories are read.
    ///
    /// # Errors
    ///
    /// [`CodecError::NoSuchPage`] where the file has fewer pages, or has one;
    /// otherwise as [`Self::open`].
    #[inline]
    pub fn open_page(mut reader: R, page: NonZeroU32, engine: &Engine) -> Result<Self, CodecError> {
        let mut chain = Chain::of(&mut reader)?;
        let mut found = chain.next_page(&mut reader)?;
        // The first of several has a number, and one alone has none.
        if page == NonZeroU32::MIN && chain.clone().next_page(&mut reader)?.is_none() {
            return Err(CodecError::NoSuchPage);
        }
        for _ in 1..page.get() {
            found = chain.next_page(&mut reader)?;
            if found.is_none() {
                break;
            }
        }
        Self::open_from(reader, chain, found, engine)
    }

    /// Open the page whose own image is in the directory `found`, which the
    /// `chain` is just past. A refusal's commands copy that image.
    ///
    /// # Errors
    ///
    /// [`CodecError::NoSuchPage`] where none was found; otherwise as
    /// [`Self::open`].
    fn open_from(
        reader: R,
        chain: Chain,
        found: Option<Link>,
        engine: &Engine,
    ) -> Result<Self, CodecError> {
        let own = found.ok_or(CodecError::NoSuchPage)?;
        Self::read_levels(reader, chain, own, engine)
            .map_err(|refusal| refusal.of_the_image(own.ifd))
    }

    /// [`Self::open_from`], whose refusals are worded as of the first image of
    /// the file.
    ///
    /// # Errors
    ///
    /// As [`Self::open`].
    fn read_levels(
        reader: R,
        mut chain: Chain,
        own: Link,
        engine: &Engine,
    ) -> Result<Self, CodecError> {
        let first_ifd = own.ifd;
        let unlimited = Decoder::new(AtPage {
            file: reader,
            position: 0,
            header: chain.header_at(own.place),
        })?;
        let mut limits = Limits::default();
        // One limit for a chunk, whether or not it is compressed: an image in a
        // single strip that is not would otherwise be held to half of it.
        limits.intermediate_buffer_size = limits.decoding_buffer_size;
        let mut decoder = unlimited.with_limits(limits.clone());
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
        let first = tiling_of(&mut decoder, first_ifd, &base, &remedy, (&limits, colours))?;
        let model = first.colour.model();
        let mut tilings = vec![first];
        let mut ladder = Ladder::new(size);
        let mut current_ifd = first_ifd;
        // One that is not marked as reduced begins another page.
        while let Some(link) = chain
            .next_link(decoder.inner())?
            .filter(|link| link.is_reduced)
        {
            decoder.next_image()?;
            current_ifd = link.ifd;
            let (level_width, level_height) = decoder.dimensions()?;
            let Some(level) = ladder.level_below(level_width, level_height) else {
                return Err(CodecError::Unsupported {
                    what: format!(
                        "IFD {current_ifd} is marked as a reduced version of the image before \
                        it, and is not one; a page holds one image and its reductions, and a \
                        copy holds the page's first image alone"
                    ),
                    remedy,
                });
            };
            let stored = Stored::read(&mut decoder)?;
            let tiling = tiling_of(
                &mut decoder,
                current_ifd,
                &stored,
                &remedy,
                (&limits, colours),
            )?;
            if tiling.colour.model() != model {
                return Err(CodecError::Unsupported {
                    what: format!(
                        "IFD {current_ifd} is marked as a reduced version of the image before \
                        it, and is another kind of picture; the images of a page are all gray, \
                        all RGB or all CMYK, and a copy holds the page's first image alone"
                    ),
                    remedy,
                });
            }
            tilings.push(tiling);
            ladder.reduced.push(level);
        }
        Ok(Self {
            decoder,
            limits,
            first_ifd,
            ladder,
            layout: layout_of(model),
            tilings,
            remedy,
            orientation,
            current_ifd,
        })
    }

    /// The width and height of the tiles of the page's own image, where it is
    /// tiled.
    fn tile(&self) -> Option<(u32, u32)> {
        let base = self.tilings.first()?;
        let (width, height) = base.chunk;
        (base.kind == ChunkType::Tile).then_some((width.get(), height.get()))
    }

    /// Decode the axis-aligned region `(x, y, w, h)` — in *this level's*
    /// coordinates — by decoding exactly the tiles or strips it touches.
    ///
    /// # Errors
    ///
    /// Propagates decode failures; rejects out-of-bounds requests as
    /// [`CodecError::Corrupt`] (they indicate a caller bug, not a client
    /// error — the evaluation layer already clipped).
    #[inline]
    pub fn decode_region(
        &mut self,
        level_number: usize,
        x: u32,
        y: u32,
        width: NonZeroU32,
        height: NonZeroU32,
    ) -> Result<Raster, CodecError> {
        let (level, tiling) = self
            .ladder
            .level(level_number)
            .zip(self.tilings.get(level_number).cloned())
            .ok_or_else(|| CodecError::corrupt(format!("no level {level_number}")))?;
        let (Some(right), Some(bottom)) = (
            edge_within(x, width, level.width),
            edge_within(y, height, level.height),
        ) else {
            return Err(CodecError::corrupt("region outside level bounds"));
        };
        let level_ifd = self.first_ifd.saturating_add(level_number);
        if self.current_ifd != level_ifd {
            // The decoder counts from the page.
            self.decoder.seek_to_image(level_number)?;
            self.current_ifd = level_ifd;
        }
        let (chunk_width, chunk_height) = tiling.chunk;
        let chunks_across = Scale::one_to(chunk_width).up(level.width);

        let mut out = Raster::zeroed(width.get(), height.get(), self.layout)?;
        for chunk_row in Scale::one_to(chunk_height).covering(y, height.get()) {
            for chunk_col in Scale::one_to(chunk_width).covering(x, width.get()) {
                let index = chunk_row
                    .saturating_mul(chunks_across)
                    .saturating_add(chunk_col);
                // Intersect this chunk's footprint with the request.
                let chunk_left = chunk_col.saturating_mul(chunk_width.get());
                let chunk_top = chunk_row.saturating_mul(chunk_height.get());
                let left = x.max(chunk_left);
                let top = y.max(chunk_top);
                let asked = CopyRect {
                    src_x: left.saturating_sub(chunk_left),
                    src_y: top.saturating_sub(chunk_top),
                    width: right
                        .min(chunk_left.saturating_add(chunk_width.get()))
                        .saturating_sub(left),
                    height: bottom
                        .min(chunk_top.saturating_add(chunk_height.get()))
                        .saturating_sub(top),
                };
                let part = self.decode_part(&tiling, index, asked)?;
                out.blit(
                    &part,
                    CopyRect {
                        src_x: 0,
                        src_y: 0,
                        ..asked
                    },
                    left.saturating_sub(x),
                    top.saturating_sub(y),
                )?;
            }
        }
        Ok(out)
    }

    /// Refuse one chunk of the current level by its own frame header, where it
    /// is a JPEG or a WebP.
    ///
    /// No tag says what kind of JPEG a chunk is, and the TIFF reader compares
    /// no chunk with another, nor its frame with the tags. One that ends before
    /// it has the header is damaged, which the decoder says of it. One longer
    /// than the reader's limit is not read here, for the reader refuses it
    /// unread.
    ///
    /// # Errors
    ///
    /// [`CodecError::Unsupported`] when no chunk may have such a frame.
    /// [`CodecError::Corrupt`] when the file cannot be read.
    fn refuse_unread_frame(&mut self, tiling: &Tiling, index: u32) -> Result<(), CodecError> {
        let limit = self.limits.intermediate_buffer_size;
        let Some(extent) = index
            .to_usize()
            .and_then(|at| tiling.framed.get(at))
            .filter(|(_, length)| length.to_usize().is_some_and(|bytes| bytes <= limit))
        else {
            return Ok(());
        };
        let coded = read_extent(self.decoder.inner(), *extent).map_err(TiffError::IoError)?;
        let (width, full) = (tiling.chunk.0.get(), tiling.chunk.1.get());
        let (_, rows) = self.decoder.chunk_data_dimensions(index);
        // A tile is whole. A strip is as high as the rows it holds.
        let height = match tiling.kind {
            ChunkType::Tile => full,
            ChunkType::Strip => rows,
        };
        // A last one may be coded as high as any other: libtiff drops the rows
        // past the image, and the decoder reads none of them. All are decoded,
        // so they are held to its limit.
        let whole = full
            .to_usize()
            .unwrap_or(usize::MAX)
            .saturating_mul(tiling.row_bytes);
        let highest = if whole <= self.limits.decoding_buffer_size {
            full
        } else {
            height
        };
        let frame = Frame::of(&coded);
        match frame.and_then(|own| own.fault((width, height), highest, tiling.stated)) {
            Some(Fault {
                what,
                is_read_by_vips,
            }) => Err(CodecError::Unsupported {
                what: format!(
                    "IFD {} has {} of {what}, which is not read",
                    self.current_ifd,
                    named(tiling.kind)
                ),
                remedy: if is_read_by_vips {
                    self.remedy.clone().of_the_image(self.first_ifd)
                } else {
                    Remedy::words("export it again from its source")
                },
            }),
            None => Ok(()),
        }
    }

    /// The samples of `part` of one chunk of the current level, as they are
    /// stored, tightly packed.
    ///
    /// # Errors
    ///
    /// [`CodecError::Unsupported`] when no chunk may have the frame it has.
    /// [`CodecError::Corrupt`] if the TIFF reader rejects the chunk.
    fn read_samples(
        &mut self,
        tiling: &Tiling,
        index: u32,
        part: CopyRect,
    ) -> Result<Samples, CodecError> {
        self.refuse_unread_frame(tiling, index)?;
        let mut chunk = DecodingResult::U8(Vec::new());
        // Asked for less than a whole tile's width, tiff 0.11.3 reads row by
        // row and skips the padding between, and then takes some sound LZW
        // tiles for cut short (image-rs/image-tiff issue 395).
        self.decoder
            .read_chunk_to_buffer(&mut chunk, index, tiling.row_bytes)?;
        samples_of(chunk, tiling, part)
    }

    /// Decode `part` of one chunk of the current level into a raster.
    ///
    /// The rest of the chunk is let go before anything is made of its samples:
    /// a strip is as wide as the image, and may be the whole of it.
    ///
    /// # Errors
    ///
    /// As [`Self::read_samples`], for each chunk it is made of.
    fn decode_part(
        &mut self,
        tiling: &Tiling,
        index: u32,
        part: CopyRect,
    ) -> Result<Raster, CodecError> {
        let (layout, colour) = (self.layout, &tiling.colour);
        let samples = match tiling.packing {
            Packing::Bits | Packing::Pixels => self.read_samples(tiling, index, part)?,
            Packing::YCbCr => rgb_from_ycbcr(self.read_samples(tiling, index, part)?),
            Packing::Planes(apart) => {
                let planes = iter::successors(Some(index), |plane| plane.checked_add(apart))
                    .take(samples_to_a_pixel(colour.model(), tiling.alpha))
                    .map(|plane| self.read_samples(tiling, plane, part))
                    .collect::<Result<Vec<_>, _>>()?;
                interleaved(planes)?
            }
        };
        let size = (part.width, part.height);
        as_served(samples, tiling.alpha, colour, layout, size)
    }
}

/// The picture, `width` by `height` pixels of `layout`, that `samples` are as
/// they are served: in sRGB, by what their `colour` is said to be, and over
/// white where there is `alpha` after each.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when the colours are not converted;
/// [`CodecError::Raster`] when the samples are not so many pixels.
fn as_served(
    samples: Samples,
    alpha: Option<Alpha>,
    colour: &Conversion,
    layout: Layout,
    (width, height): (u32, u32),
) -> Result<Raster, CodecError> {
    let Some(kind) = alpha else {
        let pixels = colour.to_srgb(samples)?;
        return Ok(Raster::new(width, height, layout, pixels)?);
    };
    // A conversion is of the colours themselves, and not of what their
    // alpha leaves of them.
    let is_converted = colour.is_needed() || colour.model() == Model::Cmyk;
    let is_divided = kind == Alpha::Associated && is_converted;
    let (stored, covering) = parted(samples, colour.model().samples().into(), is_divided);
    let colours = colour.to_srgb(stored)?;
    let pixels = colours
        .chunks(layout.channels())
        .zip(colour.at_8_bits(covering))
        .flat_map(|(one, over)| one.iter().copied().chain([over]))
        .collect();
    let picture = AlphaRaster::new(width, height, layout, pixels)?;
    Ok(if kind == Alpha::Associated && !is_divided {
        picture.flatten_multiplied_over_white()
    } else {
        picture.flatten_over_white()
    })
}

/// How many samples of a pixel are served: its colour, of this `model`, and its
/// `alpha`.
fn samples_to_a_pixel(model: Model, alpha: Option<Alpha>) -> usize {
    usize::from(model.samples()).saturating_add(usize::from(alpha.is_some()))
}

/// What a refusal calls the chunks of a `kind`.
const fn named(kind: ChunkType) -> &'static str {
    match kind {
        ChunkType::Strip => "strips",
        ChunkType::Tile => "tiles",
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
    /// The order of the bits in each byte: 1 is from the highest to the lowest,
    /// and 2 the other way (`FillOrder`; TIFF 6.0, page 32).
    fill_order: u16,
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
            fill_order: decoder.find_tag_unsigned(Tag::FillOrder)?.unwrap_or(1),
            has_profile: decoder.image_ifd().find_entry(Tag::IccProfile).is_some(),
        })
    }

    /// The alpha that is the first sample after the colour.
    fn alpha(&self) -> Option<Alpha> {
        match self.extra.first() {
            Some(1) => Some(Alpha::Associated),
            Some(2) => Some(Alpha::Unassociated),
            _ => None,
        }
    }

    /// Whether a sample other than [`Self::alpha`] is said to be alpha, or the
    /// file says less of its samples than there are, so that the first it
    /// speaks of may be another one.
    fn has_unread_alpha(&self) -> bool {
        let is_alpha = |kind: &u16| matches!(kind, 1 | 2);
        let further = usize::from(self.samples.saturating_sub(self.colour_samples()));
        self.extra.iter().skip(1).any(is_alpha)
            || (self.alpha().is_some() && self.extra.len() != further)
    }

    /// Why the tiff crate, with the features it is built with here, does not
    /// decompress these samples, or `None` where it does.
    fn fault_of_the_compression(&self) -> Option<String> {
        let compression = self.compression;
        let is_plain = matches!(
            compression,
            CompressionMethod::None
                | CompressionMethod::LZW
                | CompressionMethod::Deflate
                | CompressionMethod::OldDeflate
                | CompressionMethod::PackBits
        );
        let (is_read, what) = if compression == CompressionMethod::ModernJPEG {
            // The decoder reads no frame of more samples to a pixel.
            let in_a_frame = if self.planes == PlanarConfiguration::Planar {
                1
            } else {
                self.samples
            };
            (
                self.bits != 1 && in_a_frame <= 4,
                "read of samples of 8 bits and up to 4 to a pixel alone",
            )
        } else if compression == CompressionMethod::Fax4 {
            (self.bits == 1, "read of 1-bit gray alone")
        } else if compression == CompressionMethod::WebP {
            (
                self.color == PhotometricInterpretation::RGB
                    && self.bits == 8
                    && self.planes == PlanarConfiguration::Chunky,
                "read of 8-bit RGB with its samples together alone",
            )
        } else {
            (is_plain, "not read")
        };
        (!is_read).then(|| format!("is compressed with {compression:?}, which is {what}"))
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

    /// What makes a servable copy of a TIFF whose page's own image is such a one,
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
            // libtiff does not read the tag for a compression that has none.
            _ if !is_lossless => true,
            Predictor::None => true,
            Predictor::Horizontal => matches!(self.bits, 8 | 16),
            Predictor::FloatingPoint => matches!(self.format, SampleFormat::IEEEFP),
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
        let is_alpha = self.alpha().is_some();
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
        let is_divided_wrong =
            self.alpha() == Some(Alpha::Associated) && self.color == Colour::WhiteIsZero;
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
                Some(match self.alpha() {
                    None => picture,
                    Some(_) if self.bits == 8 => picture.over_white(true, 8),
                    Some(Alpha::Unassociated) => picture.high_bytes().over_white(true, 8),
                    Some(Alpha::Associated) => picture.high_bytes_as_stored().over_white(true, 8),
                })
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
                    .then("linear", "lab.v", &["0.392156862745 1 1", "0 -128 -128"])
                    .then("copy", "labelled.v", &["--interpretation", "lab"])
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
    steps: Vec<Step>,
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
        let files = [operation, &prepared, output];
        steps.push(Step::program("vips", &[&files, arguments].concat()));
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
            let count = kept.to_string();
            self.then("extract_band", "extract_band.v", &["0", "--n", &count])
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

    /// [`Self::high_bytes`] of colours stored multiplied by their alpha, which
    /// libvips divides by it as it loads them: they are what they were stored
    /// as while they are cut, and then divided again. A 32-bit float does not
    /// hold the product of two samples of 16 bits.
    fn high_bytes_as_stored(self) -> Self {
        self.then("cast", "wide.v", &["double"])
            .then("premultiply", "multiplied.v", &["--max-alpha", "65535"])
            .then("round", "stored.v", &["rint"])
            .then("cast", "short.v", &["ushort"])
            .high_bytes()
            .then("cast", "bytes.v", &["double"])
            .then("unpremultiply", "divided.v", &["--max-alpha", "255"])
    }

    /// The picture over white, where it has alpha, in samples of 8 or of 16
    /// `bits`, each rounded to the nearest: `vips flatten` rounds whole numbers
    /// down, and a 32-bit float does not hold the product of two of 16 bits.
    fn over_white(self, is_alpha: bool, bits: u16) -> Self {
        if !is_alpha {
            return self;
        }
        let (white, format) = if bits == 16 {
            ("65535", "ushort")
        } else {
            ("255", "uchar")
        };
        self.then("cast", "double.v", &["double"])
            .then("flatten", "flatten.v", &["--background", white])
            .then("round", "round.v", &["rint"])
            .then("cast", "whole.v", &[format])
    }

    /// These steps, and the pyramid.
    fn pyramid(self) -> Commands {
        Commands::pyramid(self.input, self.steps, &self.prepared)
    }
}

/// The layout that samples of a `model` are served in, over white where they have
/// alpha.
const fn layout_of(model: Model) -> Layout {
    match model {
        Model::Gray | Model::GrayAlpha => Layout::Gray8,
        Model::Rgb | Model::RgbAlpha | Model::Cmyk => Layout::Rgb8,
    }
}

/// The colour profile of the image the decoder points at, or `None` where it
/// has none.
///
/// One longer than the engine reads is not read past its limit, which the engine
/// refuses. Of one that the file ends within there are no bytes, and the engine
/// says of none that they are no profile.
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
        .map_or_else(profile_limit, |count| count.min(profile_limit()));
    let mut bytes = vec![0; held];
    let read = tags.find_tag_bytes(Tag::IccProfile, &mut bytes, 0);
    match read {
        Ok(_) => {}
        // The file ends before the profile does.
        Err(TiffError::IoError(err)) if err.kind() != io::ErrorKind::UnexpectedEof => {
            return Err(CodecError::corrupt(format!(
                "cannot read the profile: {err}"
            )));
        }
        Err(_) => bytes.clear(),
    }
    Ok(Some(Statement::Profile(bytes.into())))
}

/// How the image the decoder points at, IFD number `ifd`, is to be decoded.
/// `remedy` is a refusal's: that of the page's own image, the one vips reads. The
/// engine converts its samples by the profile beside it.
///
/// # Errors
///
/// [`CodecError::Unsupported`] when its samples are not in the matrix, or its
/// chunks are stored in a way that is not read.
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
    let chunk = chunk_sides(decoder.chunk_dimensions())?;
    if stored.has_unread_alpha() {
        return Err(refused(format_args!(
            "has {} samples to a pixel of {:?}, of which it says {:?}: alpha is read where it is \
            the first after the colour, and the only one",
            stored.samples, stored.color, stored.extra
        )));
    }
    let alpha = stored.alpha();
    let has_planes = stored.planes == PlanarConfiguration::Planar;
    let told = match (stored.format, decoder.colortype().ok(), alpha) {
        (SampleFormat::Uint, Some(ColorType::Gray(1 | 8 | 16)), None) => Some(Model::Gray),
        // The decoder does not invert gray whose zero is white beside alpha.
        (
            SampleFormat::Uint,
            Some(ColorType::Multiband {
                bit_depth: 8 | 16,
                num_samples: 2,
            }),
            Some(_),
        ) if stored.color == PhotometricInterpretation::BlackIsZero => Some(Model::Gray),
        (SampleFormat::Uint, Some(ColorType::RGB(8 | 16)), None)
        | (SampleFormat::Uint, Some(ColorType::RGBA(8 | 16)), Some(_)) => Some(Model::Rgb),
        (SampleFormat::Uint, Some(ColorType::YCbCr(8)), None) if !has_planes => Some(Model::Rgb),
        (SampleFormat::Uint, Some(ColorType::CMYK(8 | 16)), None)
        | (SampleFormat::Uint, Some(ColorType::CMYKA(8 | 16)), Some(_)) => Some(Model::Cmyk),
        _ => None,
    };
    let Some(model) = told else {
        return Err(refused(format_args!(
            "is {:?}, {}\u{d7}{}-bit ({:?}, {:?}), where gray of 1, 8 and 16 bits, and RGB and \
            CMYK of 8 and 16 bits, are served",
            stored.color, stored.samples, stored.bits, stored.format, stored.planes
        )));
    };
    let packing = if stored.bits == 1 {
        Packing::Bits
    } else if stored.color == PhotometricInterpretation::YCbCr {
        Packing::YCbCr
    } else if has_planes && (model != Model::Gray || alpha.is_some()) {
        let (width, height) = decoder.dimensions()?;
        let across = Scale::one_to(chunk.0).up(width);
        Packing::Planes(across.saturating_mul(Scale::one_to(chunk.1).up(height)))
    } else {
        // One plane is the same either way.
        Packing::Pixels
    };
    // Whether the crate can lay these samples out at all: it cannot where
    // chroma is subsampled outside a JPEG.
    decoder.image_chunk_buffer_layout(0)?;
    if let Some(fault) = stored.fault_of_the_compression() {
        return Err(refused(format_args!("{fault}")));
    }
    let is_framed = matches!(
        stored.compression,
        CompressionMethod::ModernJPEG | CompressionMethod::WebP
    );
    // A chunk of one plane holds one sample of each pixel.
    let held = match packing {
        Packing::Planes(_) => 1,
        Packing::Bits | Packing::Pixels | Packing::YCbCr => samples_to_a_pixel(model, alpha),
    };
    let row_bits = Layout::Gray8
        .run_len(chunk.0.get())
        .saturating_mul(held)
        .saturating_mul(stored.bits.into());
    let depth = Depth::holding(stored.bits);
    let tiling = Tiling {
        kind: decoder.get_chunk_type(),
        chunk,
        packing,
        stated: stored.color,
        colour: engine.conversion(profile.cloned(), model, depth),
        alpha,
        row_bytes: row_bits.div_ceil(8),
        framed: if is_framed {
            extents_of(decoder)?
        } else {
            Arc::default()
        },
    };
    if let Some(fault) = fault_of_the_decoder(decoder, stored, &tiling, limits) {
        return Err(refused(format_args!("{fault}")));
    }
    Ok(tiling)
}

/// Where each chunk of the image the decoder points at starts, and its length:
/// both in bytes, and in the order the file numbers them.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when a tag is malformed.
fn extents_of<R>(decoder: &mut Decoder<R>) -> Result<Arc<[(u64, u64)]>, CodecError>
where
    R: Read + Seek,
{
    let (offsets, counts) = match decoder.get_chunk_type() {
        ChunkType::Strip => (Tag::StripOffsets, Tag::StripByteCounts),
        ChunkType::Tile => (Tag::TileOffsets, Tag::TileByteCounts),
    };
    let starts = decoder.get_tag_u64_vec(offsets)?;
    let lengths = decoder.get_tag_u64_vec(counts)?;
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

/// Why a chunk is not decoded.
struct Fault {
    /// What it is, for a message.
    what: String,
    /// Whether libvips reads such a chunk, and so makes a copy of the master.
    is_read_by_vips: bool,
}

impl Fault {
    /// That of a chunk of a kind no test shows that libvips reads.
    fn unread(what: impl Into<String>) -> Self {
        Self {
            what: what.into(),
            is_read_by_vips: false,
        }
    }
}

/// What the headers of a chunk say of the picture in it.
enum Frame {
    /// A JPEG's: the marker of its frame header, the bits to a sample, its width
    /// and height, and its components.
    Jpeg(u8, u8, (u32, u32), Components),
    /// A WebP's: its width and height.
    WebP((u32, u32)),
}

/// The components of a JPEG.
struct Components {
    /// How often each is sampled, across in the high four bits and down in the
    /// low.
    samplings: Vec<u8>,
    /// The samplings of those the first scan has, where there is a scan and the
    /// frame has each of them.
    scanned: Option<Vec<u8>>,
}

impl Frame {
    /// The frame of a chunk that is `coded` as a JPEG or as a WebP, or `None`
    /// where it ends before it has one.
    fn of(coded: &[u8]) -> Option<Self> {
        if coded.starts_with(b"RIFF") {
            let decoder = image_webp::WebPDecoder::new(io::Cursor::new(coded)).ok()?;
            return Some(Self::WebP(decoder.dimensions()));
        }
        let (marker, header) = frame_segment(coded)?;
        let (&[bits, top, bottom, left, right, count], listed) = header.split_first_chunk()?;
        let side = |high, low| u16::from_be_bytes([high, low]).into();
        let components = listed.as_chunks().0.get(..count.into())?;
        let sampling_of = |wanted: u8| {
            let mut named = components.iter();
            named.find_map(|[name, sampling, _]| (*name == wanted).then_some(*sampling))
        };
        let scanned = segment(coded, |found| found == 0xDA).and_then(|(_, body)| {
            let (among, selected) = body.split_first()?;
            let selectors = selected.as_chunks().0.get(..usize::from(*among))?;
            selectors
                .iter()
                .map(|[name, _]| sampling_of(*name))
                .collect()
        });
        Some(Self::Jpeg(
            marker,
            bits,
            (side(left, right), side(top, bottom)),
            Components {
                samplings: components
                    .iter()
                    .map(|[_, sampling, _]| *sampling)
                    .collect(),
                scanned,
            },
        ))
    }

    /// Why this may not be the frame of a chunk of these `sides`, its width and
    /// height, of a TIFF whose samples are `stated` to be these, or `None` where
    /// it may. A JPEG may be as high as the `highest` instead.
    fn fault(
        self,
        sides: (u32, u32),
        highest: u32,
        stated: PhotometricInterpretation,
    ) -> Option<Fault> {
        let (name, own, or_as_high) = match self {
            // The decoder reads one, but libvips, the judge of a TIFF, does not:
            // nothing says that its pixels are right.
            Self::Jpeg(0xCB, ..) => {
                return Some(Fault::unread("lossless JPEG in arithmetic coding"));
            }
            Self::Jpeg(0xC5..=0xC7 | 0xCD..=0xCF | 0xDE, ..) => {
                return Some(Fault::unread("hierarchical JPEG"));
            }
            Self::Jpeg(_, bits, ..) if bits > 8 => {
                return Some(Fault::unread(format!("JPEG of {bits}-bit samples")));
            }
            Self::Jpeg(marker, _, own, components) => {
                if marker == 0xC3
                    && let Some(fault) = components.fault_of_lossless(stated)
                {
                    return Some(fault);
                }
                ("JPEG", own, highest)
            }
            Self::WebP(own) => ("WebP", own, sides.1),
        };
        // The decoder takes the samples of one for those of a chunk of the
        // right sides, row after row, and the picture comes out sheared.
        let is_right = own == sides || own == (sides.0, or_as_high);
        (!is_right).then(|| {
            Fault::unread(format!(
                "{}\u{d7}{} pixels and in one of them a {name} of {}\u{d7}{}",
                sides.0, sides.1, own.0, own.1
            ))
        })
    }
}

impl Components {
    /// Why a lossless JPEG in Huffman coding with these is not decoded, in a TIFF
    /// that has `stated` what they are, or `None` where it is of a shape that is
    /// held to libvips's pixels: one component, or the three of RGB, each at every
    /// pixel and all in the first scan.
    ///
    /// The decoder takes any three for luma and chroma, and calls what it does not
    /// read corrupt.
    fn fault_of_lossless(&self, stated: PhotometricInterpretation) -> Option<Fault> {
        let count = self.samplings.len();
        let scanned = self.scanned.as_deref();
        let samples = |sampling: &u8| u32::from((sampling >> 4_i32).saturating_mul(sampling & 15));
        // The most a scan of several may have to a unit (ITU-T T.81, B.2.3).
        let is_overfull = scanned
            .is_some_and(|scan| scan.len() > 1 && scan.iter().map(samples).sum::<u32>() > 10);
        let is_apart = scanned.is_some_and(|scan| scan.len() != count);
        let what = match (count, stated) {
            (1, _) => return None,
            // The decoder reads one, but libvips does not: nothing says that its
            // colours are right.
            (_, PhotometricInterpretation::YCbCr) => {
                "lossless JPEG whose components are luma and chroma".to_owned()
            }
            _ if is_overfull => {
                "lossless JPEG with more samples to a unit than a scan may have".to_owned()
            }
            (3, PhotometricInterpretation::RGB) => {
                if is_apart {
                    "lossless JPEG whose components are not in one scan".to_owned()
                } else if self.samplings.iter().all(|sampling| *sampling == 0x11) {
                    return None;
                } else if self.samplings.iter().min() == self.samplings.iter().max() {
                    "lossless JPEG with several samples of each component to a unit".to_owned()
                } else {
                    "lossless JPEG whose components are subsampled".to_owned()
                }
            }
            _ => format!("lossless JPEG of {count} components"),
        };
        let is_read_by_vips = !is_overfull
            && matches!(
                (count, stated),
                (3, PhotometricInterpretation::RGB) | (4, PhotometricInterpretation::CMYK)
            );
        Some(Fault {
            what,
            is_read_by_vips,
        })
    }
}

/// The marker of the frame header of a `jpeg`, and the bits to a sample it
/// gives, as [`frame_segment`] finds it.
fn frame_header(jpeg: &[u8]) -> Option<(u8, u8)> {
    let (marker, header) = frame_segment(jpeg)?;
    Some((marker, *header.first()?))
}

/// The marker of the frame header of a `jpeg`, and what follows its length
/// (ITU-T T.81, B.2.2), or `None` where it ends before it has one. A
/// hierarchical one has a header for all its frames before them (B.3.2), of the
/// same form, and it is that one.
fn frame_segment(jpeg: &[u8]) -> Option<(u8, &[u8])> {
    segment(
        jpeg,
        |marker| matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF | 0xDE),
    )
}

/// The first marker of a `jpeg` that `is_wanted`, and what follows the length of
/// its segment, or `None` where it ends before it has one.
fn segment(jpeg: &[u8], is_wanted: impl Fn(u8) -> bool) -> Option<(u8, &[u8])> {
    let mut rest = jpeg;
    loop {
        let (&[first, marker, high, low], body) = rest.split_first_chunk()?;
        let next = match (first, marker) {
            (0xFF, found) if is_wanted(found) => return Some((marker, body)),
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
    let compression = stored.compression;
    // It reads no such tag, and takes the bits of every byte in the one order.
    // A JPEG's are in that order whatever the tag says, for libtiff too.
    if stored.fill_order == 2 && compression != CompressionMethod::ModernJPEG {
        return Some("states a FillOrder of 2, which is not read".to_owned());
    }
    if stored.predictor != Predictor::None {
        let number = stored.predictor.to_u16();
        // It undoes a predictor whatever the compression is. No other has one
        // (libtiff reads the tag for these alone), so nothing was predicted.
        let has_predictor = matches!(
            compression,
            CompressionMethod::LZW | CompressionMethod::Deflate | CompressionMethod::OldDeflate
        );
        if !has_predictor {
            return Some(format!(
                "states a Predictor of {number} and is compressed with {compression:?}, which has \
                none"
            ));
        }
        if stored.bits < 8 {
            return Some(format!(
                "states a Predictor of {number} for {}-bit samples, which is not read",
                stored.bits
            ));
        }
    }
    // The rows are its own count: it clips the image's bottom edge in the first
    // plane alone.
    let largest = match tiling.packing {
        Packing::Planes(apart) => apart,
        Packing::Bits | Packing::Pixels | Packing::YCbCr => 0,
    };
    let (_, rows) = decoder.chunk_data_dimensions(largest);
    // A strip may be declared higher than the image it holds.
    let height = match tiling.kind {
        ChunkType::Strip => rows,
        ChunkType::Tile => tiling.chunk.1.get(),
    };
    let chunks = || {
        let (name, width) = (named(tiling.kind), tiling.chunk.0);
        format!("{name} of {width}\u{d7}{height} pixels")
    };
    // It counts the declared columns and rows of a fax in 16 bits, makes its
    // JPEG decoder with that one's own limit, and no WebP has longer sides.
    let (longest, most) = if compression == CompressionMethod::Fax4 {
        let declared = tiling.chunk.0.max(tiling.chunk.1);
        (declared.get(), u32::from(u16::MAX))
    } else if matches!(
        compression,
        CompressionMethod::ModernJPEG | CompressionMethod::WebP
    ) {
        (tiling.chunk.0.get().max(height), 1 << 14_u32)
    } else {
        (0, 0)
    };
    if longest > most {
        return Some(format!(
            "has {} compressed with {compression:?}, one side of them {longest}, which is read up \
            to {most}",
            chunks()
        ));
    }
    // It drops an extra sample as it reads a chunky tile
    // (`decoder/image.rs`, the last branch of `expand_chunk`), but for an alpha
    // right after the colour.
    let kept = stored
        .colour_samples()
        .saturating_add(tiling.alpha.is_some().into());
    if stored.planes == PlanarConfiguration::Chunky && stored.samples > kept {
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
        if compression == CompressionMethod::LZW {
            return Some(format!("{has}, compressed with LZW, which is not read"));
        }
    }
    // It refuses to decode a chunk past its limit.
    let bytes = rows
        .to_usize()
        .unwrap_or(usize::MAX)
        .saturating_mul(tiling.row_bytes);
    let limit = limits.decoding_buffer_size;
    (bytes > limit).then(|| {
        format!(
            "has {}, {bytes} bytes to decode, past the limit of {limit}",
            chunks()
        )
    })
}

/// A chunk's `width` and `height`, neither of them zero.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when one is.
fn chunk_sides((width, height): (u32, u32)) -> Result<(NonZeroU32, NonZeroU32), CodecError> {
    NonZeroU32::new(width)
        .zip(NonZeroU32::new(height))
        .ok_or_else(|| CodecError::corrupt("level has empty tiles or strips"))
}

/// How a TIFF writes its numbers, as its first four bytes tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Notation {
    /// Whether the lowest byte of a number comes first, or the highest.
    is_little_endian: bool,
    /// Whether the file is a `BigTIFF`, whose places are 8 bytes long and not 4.
    is_bigtiff: bool,
}

impl Notation {
    /// That of a file that starts so, or `None` where it is no TIFF.
    fn of(magic: &[u8]) -> Option<Self> {
        let (is_little_endian, is_bigtiff) = match magic.first_chunk()? {
            b"II*\0" => (true, false),
            b"MM\0*" => (false, false),
            b"II+\0" => (true, true),
            b"MM\0+" => (false, true),
            _ => return None,
        };
        Some(Self {
            is_little_endian,
            is_bigtiff,
        })
    }

    /// Bytes to a place in the file, and to a count of a tag's values.
    const fn place_width(self) -> usize {
        if self.is_bigtiff { 8 } else { 4 }
    }

    /// Bytes to an entry of a directory: a tag, a type, a count, and a value or
    /// the place of one.
    const fn entry_length(self) -> u64 {
        if self.is_bigtiff { 20 } else { 12 }
    }

    /// A `place` in the file, as the file writes one.
    fn written(self, place: NonZeroU64) -> Vec<u8> {
        let mut bytes = place.get().to_le_bytes().to_vec();
        bytes.truncate(self.place_width());
        if !self.is_little_endian {
            bytes.reverse();
        }
        bytes
    }

    /// The number in the next `width` bytes of `file`, 8 at most.
    ///
    /// # Errors
    ///
    /// The file cannot be read, or ends before them.
    fn read<R>(self, file: &mut R, width: usize) -> io::Result<u64>
    where
        R: Read,
    {
        let mut bytes = [0; 8];
        let (read, _) = bytes.split_at_mut(width);
        file.read_exact(read)?;
        if !self.is_little_endian {
            read.reverse();
        }
        Ok(u64::from_le_bytes(bytes))
    }

    /// Whether a directory of so many `entries`, which `file` is at the first
    /// of, marks its image as a reduced-resolution version of another: bit 0 of
    /// `NewSubfileType` (TIFF 6.0, page 36).
    ///
    /// # Errors
    ///
    /// The tag does not hold one number, or the file cannot be read.
    fn is_marked_reduced<R>(self, file: &mut R, entries: u64) -> TiffResult<bool>
    where
        R: Read + Seek,
    {
        let length = entries.saturating_mul(self.entry_length());
        let mut held = io::BufReader::new(Read::take(&mut *file, length));
        let mut mark = None;
        for _ in 0..entries {
            let tag = self.read(&mut held, 2)?;
            let kind = self.read(&mut held, 2)?.to_u16().and_then(Type::from_u16);
            let values = self.read(&mut held, self.place_width())?;
            let mut value = vec![0; self.place_width()];
            held.read_exact(&mut value)?;
            // A type that is not known is passed over (TIFF 6.0, page 16).
            if let Some(known) = kind
                && tag == u64::from(Tag::NewSubfileType.to_u16())
            {
                mark = Some((known, values, value));
            }
        }
        let Some((kind, values, value)) = mark else {
            return Ok(false);
        };
        let width = match kind {
            Type::BYTE | Type::UNDEFINED => Some(1),
            Type::SHORT => Some(2),
            Type::LONG | Type::IFD => Some(4),
            Type::LONG8 | Type::IFD8 => Some(8),
            Type::ASCII
            | Type::RATIONAL
            | Type::SBYTE
            | Type::SSHORT
            | Type::SLONG
            | Type::SRATIONAL
            | Type::FLOAT
            | Type::DOUBLE
            | Type::SLONG8
            | _ => None,
        }
        .filter(|_| values == 1)
        .ok_or(TiffFormatError::InvalidTypeForTag)?;
        let mut written = value.as_slice();
        let number = if width <= self.place_width() {
            self.read(&mut written, width)?
        } else {
            // The entry holds the place of a value that does not fit in it.
            let place = self.read(&mut written, self.place_width())?;
            file.seek(SeekFrom::Start(place))?;
            self.read(file, width)?
        };
        Ok(number & 1 == 1)
    }
}

/// A directory of a TIFF, as the chain of them has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Link {
    /// Where it is in the file.
    place: NonZeroU64,
    /// Its number in the chain, from 0.
    ifd: usize,
    /// Whether it is marked as a reduced version of the image before it. The
    /// first is not, whatever its mark says.
    is_reduced: bool,
}

/// The chain of a TIFF's directories, walked from the first.
///
/// Directories alone are read, and no image is made of them, so one that is not
/// served keeps no page from being found: `Decoder::new` in tiff 0.11.3 gives
/// no decoder of a file whose first image it does not read. This walk and
/// [`AtPage`] go when a release has `Decoder::open`.
#[derive(Debug, Clone)]
struct Chain {
    /// How the file writes its numbers.
    notation: Notation,
    /// What the header has before the place of the first directory.
    start: Vec<u8>,
    /// Where the next directory is, if there is one.
    next: Option<NonZeroU64>,
    /// Where those before it are.
    passed: HashSet<NonZeroU64>,
}

impl Chain {
    /// That of `file`, before its first directory. There is always one.
    ///
    /// # Errors
    ///
    /// The file cannot be read, or its header is malformed or names no
    /// directory.
    fn of<R>(file: &mut R) -> TiffResult<Self>
    where
        R: Read + Seek,
    {
        file.seek(SeekFrom::Start(0))?;
        let mut start = vec![0; 4];
        file.read_exact(&mut start)?;
        let notation = Notation::of(&start).ok_or(TiffFormatError::TiffSignatureInvalid)?;
        if notation.is_bigtiff {
            // It states how long its places are, and then a zero.
            let mut stated = [0; 4];
            file.read_exact(&mut stated)?;
            let mut numbers = stated.as_slice();
            if (
                notation.read(&mut numbers, 2)?,
                notation.read(&mut numbers, 2)?,
            ) != (8, 0)
            {
                return Err(TiffFormatError::TiffSignatureNotFound.into());
            }
            start.extend(stated);
        }
        let first = NonZeroU64::new(notation.read(file, notation.place_width())?)
            .ok_or(TiffFormatError::ImageFileDirectoryNotFound)?;
        Ok(Self {
            notation,
            start,
            next: Some(first),
            passed: HashSet::new(),
        })
    }

    /// The header of the file, had it the directory at `place` first.
    fn header_at(&self, place: NonZeroU64) -> Vec<u8> {
        [self.start.as_slice(), &self.notation.written(place)].concat()
    }

    /// The next directory, or `None` past the last.
    ///
    /// # Errors
    ///
    /// The file cannot be read, or the directory is malformed or is one that
    /// was passed.
    fn next_link<R>(&mut self, file: &mut R) -> TiffResult<Option<Link>>
    where
        R: Read + Seek,
    {
        let Some(place) = self.next else {
            return Ok(None);
        };
        let notation = self.notation;
        let ifd = self.passed.len();
        if !self.passed.insert(place) {
            return Err(TiffFormatError::CycleInOffsets.into());
        }
        file.seek(SeekFrom::Start(place.get()))?;
        // Before the entries is their count.
        let entries = notation.read(file, if notation.is_bigtiff { 8 } else { 2 })?;
        let start = file.stream_position()?;
        // The end is read first: a count of more entries than the file holds
        // fails there. One past any number is past any file.
        let length = entries.saturating_mul(notation.entry_length());
        file.seek(SeekFrom::Start(start.saturating_add(length)))?;
        self.next = NonZeroU64::new(notation.read(file, notation.place_width())?);
        file.seek(SeekFrom::Start(start))?;
        Ok(Some(Link {
            place,
            ifd,
            is_reduced: ifd > 0 && notation.is_marked_reduced(file, entries)?,
        }))
    }

    /// The next directory that begins a page: the first, or one that is not
    /// marked as reduced. `None` where no other page begins.
    ///
    /// # Errors
    ///
    /// As [`Self::next_link`], for each directory up to that one.
    fn next_page<R>(&mut self, file: &mut R) -> TiffResult<Option<Link>>
    where
        R: Read + Seek,
    {
        while let Some(link) = self.next_link(file)? {
            if !link.is_reduced {
                return Ok(Some(link));
            }
        }
        Ok(None)
    }
}

/// A TIFF as one that begins with a page of it: the place of the first
/// directory, in the header, reads as that of the page's. Every other byte is
/// the file's own.
///
/// The header is answered from memory. A master in an object store is then not
/// asked for it again, away from the directory that was just read.
struct AtPage<R> {
    /// The file.
    file: R,
    /// Where the next read starts.
    position: u64,
    /// The header with the place of the page's directory in it.
    header: Vec<u8>,
}

impl<R: Read + Seek> Read for AtPage<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let rest = self
            .position
            .to_usize()
            .and_then(|at| self.header.get(at..))
            .filter(|bytes| !bytes.is_empty());
        let count = if let Some(mut own) = rest {
            let read = own.read(buf)?;
            let after = self
                .position
                .saturating_add(read.to_u64().unwrap_or(u64::MAX));
            self.file.seek(SeekFrom::Start(after))?;
            read
        } else {
            self.file.read(buf)?
        };
        self.position = self
            .position
            .saturating_add(count.to_u64().unwrap_or(u64::MAX));
        Ok(count)
    }
}

impl<R: Seek> Seek for AtPage<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.position = self.file.seek(pos)?;
        Ok(self.position)
    }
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

/// The samples of `part` of a decoded chunk, one of a `tiling`, tightly packed.
/// A bit is black or white.
///
/// # Errors
///
/// [`CodecError::Corrupt`] for samples of a depth that opening refuses.
fn samples_of(
    chunk: DecodingResult,
    tiling: &Tiling,
    part: CopyRect,
) -> Result<Samples, CodecError> {
    let (row, wide) = (tiling.row_bytes, tiling.chunk.0);
    match (chunk, tiling.packing) {
        (DecodingResult::U8(bits), Packing::Bits) => Ok(Samples::Eight(unpacked(&bits, row, part))),
        (DecodingResult::U8(samples), _) => Ok(Samples::Eight(cut(samples, row, wide, part))),
        (DecodingResult::U16(samples), _) => {
            Ok(Samples::Sixteen(cut(samples, row / 2, wide, part)))
        }
        _ => Err(CodecError::corrupt(OTHER_DEPTH)),
    }
}

/// The colours of pixels, so many `colours` samples to each, and the alpha after
/// each. A colour is divided by its alpha where it `is_divided`.
fn parted(samples: Samples, colours: usize, is_divided: bool) -> (Samples, Samples) {
    match samples {
        Samples::Eight(stored) => {
            let (kept, covering) = split(&stored, colours, is_divided.then_some(u8::MAX));
            (Samples::Eight(kept), Samples::Eight(covering))
        }
        Samples::Sixteen(stored) => {
            let (kept, covering) = split(&stored, colours, is_divided.then_some(u16::MAX));
            (Samples::Sixteen(kept), Samples::Sixteen(covering))
        }
    }
}

/// [`parted`] at one depth, whose `white` is given where the colours are divided:
/// each is what it was before it was multiplied, rounded to the nearest. Where
/// the alpha is none, nothing is left of the colour, and nothing is seen of it.
fn split<S>(samples: &[S], colours: usize, white: Option<S>) -> (Vec<S>, Vec<S>)
where
    S: Copy + Into<u64> + TryFrom<u64>,
{
    let (mut kept, mut covering) = (Vec::new(), Vec::new());
    for pixel in samples.chunks(colours.saturating_add(1)) {
        let Some((&alpha, colour)) = pixel.split_last() else {
            continue;
        };
        covering.push(alpha);
        let Some(most) = white else {
            kept.extend(colour);
            continue;
        };
        kept.extend(colour.iter().map(|&sample| {
            let over: u64 = alpha.into();
            sample
                .into()
                .saturating_mul(most.into())
                .saturating_add(over >> 1_u32)
                .checked_div(over)
                .and_then(|whole| S::try_from(whole).ok())
                .unwrap_or(most)
        }));
    }
    (kept, covering)
}

/// The samples of `part` of a chunk so many pixels `wide`, each of whose rows is
/// `row` samples.
fn cut<S>(samples: Vec<S>, row: usize, wide: NonZeroU32, part: CopyRect) -> Vec<S>
where
    S: Copy,
{
    let of_a_pixel = NonZeroUsize::try_from(wide).map_or(1, |pixels| row / pixels);
    let samples_in = |pixels| Layout::Gray8.run_len(pixels).saturating_mul(of_a_pixel);
    let (left, across) = (samples_in(part.src_x), samples_in(part.width));
    let (top, down) = (
        Layout::Gray8.run_len(part.src_y),
        Layout::Gray8.run_len(part.height),
    );
    let size = across.saturating_mul(down);
    // The whole of it is kept as it is.
    if size == samples.len() {
        return samples;
    }
    let mut kept = Vec::with_capacity(size);
    for line in samples.chunks(row).skip(top).take(down) {
        kept.extend(line.iter().skip(left).take(across));
    }
    kept
}

/// The pixels of `part` of a chunk of one bit to a pixel, each of whose rows is
/// `row_bytes` bytes, as gray: 0 and 255.
fn unpacked(bits: &[u8], row_bytes: usize, part: CopyRect) -> Vec<u8> {
    let sides = [part.src_x, part.width, part.src_y, part.height];
    let [left, across, top, down] = sides.map(|pixels| Layout::Gray8.run_len(pixels));
    let mut pixels = Vec::with_capacity(across.saturating_mul(down));
    for row in bits.chunks(row_bytes).skip(top).take(down) {
        let grays = row.iter().skip(left / 8).flat_map(|byte| {
            [7_u8, 6, 5, 4, 3, 2, 1, 0].map(|place| if (byte >> place) & 1 == 1 { 255 } else { 0 })
        });
        pixels.extend(grays.skip(left % 8).take(across));
    }
    pixels
}

/// The planes of a part of a chunk as pixels.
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
        (eight, []) => Ok(Samples::Eight(woven(eight))),
        ([], sixteen) => Ok(Samples::Sixteen(woven(sixteen))),
        _ => Err(CodecError::corrupt(OTHER_DEPTH)),
    }
}

/// The samples of `planes`, one of each in turn, as many as the shortest has.
fn woven<S>(planes: &[Vec<S>]) -> Vec<S>
where
    S: Copy + Default,
{
    let pixels = planes.iter().map(Vec::len).min().unwrap_or(0);
    let mut made = vec![S::default(); pixels.saturating_mul(planes.len())];
    for (place, plane) in planes.iter().enumerate() {
        let own = made.iter_mut().skip(place).step_by(planes.len());
        for (sample, stored) in own.zip(plane) {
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
        let on_size = if self.tile().is_none() && self.ladder.is_large() {
            Some(
                "large untiled TIFF: each request decodes every strip it touches, and each strip \
                is as wide as the image",
            )
        } else if self.ladder.is_large_with_one_level() {
            Some("large TIFF with one level: zoomed-out requests decode every tile they cover")
        } else {
            None
        };
        advice.extend(on_size.map(|what| Advice {
            what: what.to_owned(),
            remedy: self.remedy.clone().of_the_image(self.first_ifd),
        }));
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
    /// size with the real scale factors, where the page's own image is tiled, and
    /// one `sizes` entry per level (ascending), so viewers request only
    /// natively-cheap tiles.
    #[inline]
    fn describe(&self) -> ImageDescription {
        self.ladder.describe(self.tile())
    }

    #[inline]
    fn decode_crop(
        &mut self,
        crop: CropRect,
        output: (NonZeroU32, NonZeroU32),
    ) -> Result<Raster, CodecError> {
        let (level, region) = self.ladder.choose(crop, output);
        self.decode_region(level, region.x, region.y, region.width, region.height)
            .map_err(|refusal| refusal.of_the_image(self.first_ifd))
    }
}

#[cfg(test)]
pub(crate) mod tests;
