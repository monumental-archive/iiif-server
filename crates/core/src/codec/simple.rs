// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Masters that are decoded whole: a plain JPEG, a PNG, a GIF, a WebP, a BMP
//! and a PNM. Opening one reads its header. They have no pyramid or tiles to
//! exploit, so the first crop decodes the whole image, and every crop is cut
//! from it.
//!
//! A further kind is a signature in [`opener`], the function that opens it, and
//! a variant of [`Encoded`], which the compiler then asks how to decode.
//!
//! `check` advises converting large ones to pyramids; small images are fine
//! here.

use core::{
    cell::Cell,
    fmt,
    num::{NonZeroU32, NonZeroU64},
};
use std::io::{self, BufRead, Cursor, Read, Seek, SeekFrom};

use super::{
    Advice, CodecError, Commands, Ladder, MAX_RESIDENT_PIXELS, Master, MasterKind, Preparation,
    Remedy, frame_header, guard_resident_pixels, outside_the_matrix, sides,
};
use image_webp::WebPDecoder;
use zune_bmp::{BmpDecoder, BmpDecoderErrors};
use zune_jpeg::{
    ImageInfo, JpegDecoder,
    errors::DecodeErrors,
    zune_core::{
        bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions,
        result::DecodingResult,
    },
};
use zune_ppm::{PPMDecodeErrors, PPMDecoder};

use crate::{
    eval::CropRect,
    image::{AlphaRaster, CopyRect, Layout, Raster},
    info::ImageDescription,
};

/// A single-resolution master: its header, and its pixels once asked for.
#[derive(Debug)]
#[expect(
    clippy::module_name_repetitions,
    reason = "`jp2::Master` and `simple::Master` would SHADOW `codec::Master`, \
          the trait they implement, in any scope importing both. The \
          prefix is what keeps the implementation distinguishable from \
          the interface."
)]
pub struct SimpleMaster {
    /// The one level these formats have, its size by the header.
    ladder: Ladder,
    /// The file.
    encoded: Encoded,
    /// The layout of the raster it decodes to, by its header: gray for a file
    /// of gray samples, and RGB for any other.
    layout: Layout,
    /// What makes a pyramid of it.
    remedy: Remedy,
    /// The whole image, from the first crop on: these formats carry no
    /// pyramid to decode a region from.
    raster: Option<Raster>,
}

/// A file whose header was read and accepted.
#[derive(Debug)]
enum Encoded {
    /// A plain JPEG.
    Jpeg(Vec<u8>),
    /// A PNG.
    Png(Vec<u8>),
    /// A GIF.
    Gif(Vec<u8>),
    /// A WebP.
    Webp(Vec<u8>),
    /// A BMP.
    Bmp(Vec<u8>),
    /// A binary PGM or PPM.
    Pnm(Vec<u8>),
}

/// The name a command reads a JPEG by.
const JPEG_INPUT: &str = "in.jpg";

/// The name a command reads a PNG by.
const PNG_INPUT: &str = "in.png";

/// The name a command reads a GIF by.
const GIF_INPUT: &str = "in.gif";

/// The name a command reads a WebP by.
const WEBP_INPUT: &str = "in.webp";

/// The name a command reads a BMP by.
pub(super) const BMP_INPUT: &str = "in.bmp";

/// The name a command reads a PGM or a PPM by.
pub(super) const PNM_INPUT: &str = "in.ppm";

/// What opens a master of one of these kinds, given the whole file.
type Opener = fn(Vec<u8>) -> Result<SimpleMaster, CodecError>;

/// What opens the file whose first 12 bytes are `magic`, where it is of one of
/// these kinds.
pub(super) fn opener(magic: &[u8]) -> Option<Opener> {
    Some(match magic {
        [0xFF, 0xD8, ..] => SimpleMaster::from_jpeg,
        [0x89, b'P', b'N', b'G', ..] => SimpleMaster::from_png,
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => SimpleMaster::from_gif,
        [b'B', b'M', ..] => SimpleMaster::from_bmp,
        [b'P', b'5' | b'6', ..] => SimpleMaster::from_pnm,
        _ if magic.starts_with(b"RIFF") && magic.ends_with(b"WEBP") => SimpleMaster::from_webp,
        _ => return None,
    })
}

impl Encoded {
    /// Decode the whole image to `layout`, `width` × `height` pixels by its
    /// header.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the image data does not decode to that
    /// many pixels, or is cut short.
    fn decode(&self, layout: Layout, width: u32, height: u32) -> Result<Raster, CodecError> {
        match self {
            Self::Jpeg(bytes) => {
                let pixels = decode_jpeg(bytes, layout).map_err(|err| undecoded_jpeg(&err))?;
                Ok(Raster::new(width, height, layout, pixels)?)
            }
            Self::Png(bytes) => decode_png(bytes, layout, width, height),
            Self::Gif(bytes) => decode_gif(bytes, layout, width, height),
            Self::Webp(bytes) => decode_webp(bytes, layout, width, height),
            Self::Bmp(bytes) => decode_bmp(bytes, layout, width, height),
            Self::Pnm(bytes) => decode_pnm(bytes, layout, width, height),
        }
    }
}

impl SimpleMaster {
    /// Open a plain JPEG master by its header: one of one component is gray,
    /// and one of any other colour is RGB (incl. CMYK/YCCK, which zune-jpeg
    /// converts).
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the header is malformed;
    /// [`CodecError::Unsupported`] for a kind of JPEG that is not read, one
    /// whose height is not in its header, or a lossless one of three components
    /// that are not said to be RGB;
    /// [`CodecError::LimitExceeded`] when it declares too many pixels.
    #[inline]
    pub fn from_jpeg(bytes: Vec<u8>) -> Result<Self, CodecError> {
        let frame = frame_header(&bytes);
        if let Some((marker, bits)) = frame {
            refuse_unread_arithmetic(marker, bits)?;
        }
        let is_arithmetic = matches!(frame, Some((0xC9 | 0xCA, _)));
        let mut decoder = JpegDecoder::new(ZCursor::new(bytes.as_slice()));
        // `decode_headers` accepts kinds of JPEG that `decode` then refuses,
        // and the decoder has no public check for them. Decoding into no
        // buffer runs its own: it reads the headers, refuses those kinds, and
        // only then finds the buffer too small, before any sample. No other
        // outcome says that the kind is read.
        let Err(stop) = decoder.decode_into(&mut []) else {
            return Err(CodecError::corrupt("JPEG has no pixels"));
        };
        let Some(info) = decoder.info() else {
            return Err(jpeg_refusal(&stop, "headers"));
        };
        // The header's own facts come first: the decoder calls some of these
        // malformed, or finds them only as it decodes.
        refuse_unread(&info, is_arithmetic)?;
        if !matches!(stop, DecodeErrors::TooSmallOutput(..)) {
            return Err(jpeg_refusal(&stop, "headers"));
        }
        let colour = decoder.input_colorspace();
        // The decoder answers luma and chroma for a file with no marker for its
        // colour, which it gets wrong, and for one whose marker says so. libvips
        // reads the first right, and does not read the second.
        if info.sof.is_lossless() && colour == Some(ColorSpace::YCbCr) {
            return Err(CodecError::Unsupported {
                what: "a lossless JPEG whose three components are not said to be RGB, which the \
                    JPEG decoder takes for luma and chroma where libjpeg-turbo takes them for RGB"
                    .to_owned(),
                remedy: Remedy::commands(Commands::direct(JPEG_INPUT)),
            });
        }
        let remedy = if colour.is_some_and(is_kept_of_a_jpeg) {
            Remedy::commands(Preparation::of(JPEG_INPUT).pyramid())
        } else {
            Remedy::made_plain_first(JPEG_INPUT)
        }
        .of_a_jpeg(is_arithmetic);
        let layout = if colour == Some(ColorSpace::Luma) {
            Layout::Gray8
        } else {
            Layout::Rgb8
        };
        let size = (info.width.into(), info.height.into());
        Self::opened(size, Encoded::Jpeg(bytes), layout, remedy)
    }

    /// Open a PNG master of any colour type and depth by its header: a
    /// palette is applied, a 16-bit sample is its high byte, and alpha is
    /// composited over white.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when what comes before the image data is
    /// malformed; [`CodecError::LimitExceeded`] when it declares too many
    /// pixels.
    #[inline]
    pub fn from_png(bytes: Vec<u8>) -> Result<Self, CodecError> {
        let (size, layout, preparation) = {
            let reader = png_reader(&bytes)?;
            let info = reader.info();
            if info.color_type == png::ColorType::Indexed && info.palette.is_none() {
                return Err(CodecError::corrupt(
                    "PNG headers: an indexed image has no palette",
                ));
            }
            let (color, _) = reader.output_color_type();
            (info.size(), layout_of(color)?, preparation_of_a_png(info))
        };
        let remedy = Remedy::commands(preparation.pyramid());
        Self::opened(size, Encoded::Png(bytes), layout, remedy)
    }

    /// Open a GIF master by its header and that of its first frame, which is
    /// the picture. A palette is colour, whatever is in it.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when what comes before the first frame's pixels
    /// is malformed, or there is no frame; [`CodecError::LimitExceeded`] when
    /// it declares too many pixels.
    #[inline]
    pub fn from_gif(bytes: Vec<u8>) -> Result<Self, CodecError> {
        let (size, remedy) = {
            let mut reader = gif_reader(&bytes)?;
            let screen = (reader.width(), reader.height());
            let frame = reader
                .next_frame_info()
                .map_err(|err| gif_refusal(&err))?
                .ok_or_else(no_frame)?;
            // `vips` paints what the frame leaves bare in a colour of its own.
            let is_covered =
                (frame.left, frame.top) == (0, 0) && (frame.width, frame.height) == screen;
            let remedy = if is_covered {
                let is_keyed = frame.transparent.is_some();
                Remedy::commands(Preparation::of(GIF_INPUT).over_white(is_keyed, 8).pyramid())
            } else {
                Remedy::made_plain_first(GIF_INPUT)
            };
            ((screen.0.into(), screen.1.into()), remedy)
        };
        Self::opened(size, Encoded::Gif(bytes), Layout::Rgb8, remedy)
    }

    /// Open a WebP master, lossy or lossless, by its header. The first frame of
    /// an animation is the picture.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the header is malformed, or the file is
    /// shorter than it says; [`CodecError::LimitExceeded`] when it declares too
    /// many pixels.
    #[inline]
    pub fn from_webp(bytes: Vec<u8>) -> Result<Self, CodecError> {
        refuse_a_cut_webp(&bytes)?;
        let (size, remedy) = {
            let decoder = webp_reader(&bytes)?;
            let has_alpha = decoder.has_alpha();
            // `vips` gives such an animation alpha or none by all its frames,
            // and `vips flatten` takes the last colour of one with none.
            let remedy = if decoder.is_animated() && !has_alpha {
                Remedy::made_plain_first(WEBP_INPUT)
            } else {
                let source = Preparation::of(WEBP_INPUT);
                Remedy::commands(source.over_white(has_alpha, 8).pyramid())
            };
            (decoder.dimensions(), remedy)
        };
        Self::opened(size, Encoded::Webp(bytes), Layout::Rgb8, remedy)
    }

    /// Open a BMP master by its header. A palette is applied.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the file ends in its header, or has pixels
    /// that need a palette and none; [`CodecError::Unsupported`] for a kind of
    /// BMP that is not read, or that the decoder reads wrongly;
    /// [`CodecError::LimitExceeded`] when it declares too many pixels.
    #[inline]
    pub fn from_bmp(bytes: Vec<u8>) -> Result<Self, CodecError> {
        let is_cut = Cell::new(false);
        let mut decoder = bmp_reader(&bytes, &is_cut);
        decoder.decode_headers().map_err(|err| bmp_refusal(&err))?;
        let size = stated_size(decoder.dimensions(), "BMP")?;
        let stored = StoredBmp::read(&bytes)
            .ok_or_else(|| CodecError::corrupt("BMP headers: the file ends in them"))?;
        stored.refuse_unread(size.0, decoder.colorspace())?;
        drop(decoder);
        Self::opened(size, Encoded::Bmp(bytes), Layout::Rgb8, stored.remedy())
    }

    /// Open a binary PGM or PPM master by its header: a sample of more than 8
    /// bits is its high byte, once the largest that the file may hold is white.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the header is malformed;
    /// [`CodecError::LimitExceeded`] when it declares too many pixels.
    #[inline]
    pub fn from_pnm(bytes: Vec<u8>) -> Result<Self, CodecError> {
        let (size, layout, remedy) = {
            let mut decoder = pnm_reader(&bytes);
            decoder.decode_headers().map_err(|err| pnm_refusal(&err))?;
            let layout = if decoder.colorspace() == Some(ColorSpace::Luma) {
                Layout::Gray8
            } else {
                Layout::Rgb8
            };
            // `vips` does not scale the samples by the largest.
            let remedy = if matches!(decoder.max_value(), Some(255 | u16::MAX)) {
                Remedy::commands(Commands::direct(PNM_INPUT))
            } else {
                Remedy::made_plain_first(PNM_INPUT)
            };
            (stated_size(decoder.dimensions(), "PNM")?, layout, remedy)
        };
        Self::opened(size, Encoded::Pnm(bytes), layout, remedy)
    }

    /// The master of a file whose header declares `width` × `height` pixels,
    /// which decodes to `layout`, and which `remedy` makes a pyramid of.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when there are none;
    /// [`CodecError::LimitExceeded`] when they are too many to decode whole.
    fn opened(
        (width, height): (u32, u32),
        encoded: Encoded,
        layout: Layout,
        remedy: Remedy,
    ) -> Result<Self, CodecError> {
        let size = sides(width, height)?;
        guard_resident_pixels(width, height, &remedy)?;
        Ok(Self {
            ladder: Ladder::new(size),
            encoded,
            layout,
            remedy,
            raster: None,
        })
    }
}

/// Whether a test shows that a pyramid libvips makes of a JPEG of this
/// `colour` has the pixels it is served with.
///
/// One of CMYK or YCCK stays CMYK.
const fn is_kept_of_a_jpeg(colour: ColorSpace) -> bool {
    matches!(
        colour,
        ColorSpace::Luma | ColorSpace::RGB | ColorSpace::YCbCr
    )
}

/// What makes a PNG ready to be a pyramid.
///
/// Alpha of 16 bits is laid over white at the 8 that are served, so the copy is
/// too. One transparent colour (`tRNS`) is laid over it the same at either.
fn preparation_of_a_png(info: &png::Info<'_>) -> Preparation {
    let has_alpha = matches!(
        info.color_type,
        png::ColorType::GrayscaleAlpha | png::ColorType::Rgba
    );
    let is_deep = info.bit_depth == png::BitDepth::Sixteen;
    let source = Preparation::of(PNG_INPUT);
    if has_alpha && is_deep {
        return source.high_bytes().over_white(true, 8);
    }
    let bits = if is_deep { 16 } else { 8 };
    source.over_white(has_alpha || info.trns.is_some(), bits)
}

/// A PNG read up to its image data, whose samples decode to 8 bits, any
/// palette applied.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when what comes before the image data is malformed.
fn png_reader(bytes: &[u8]) -> Result<png::Reader<Cursor<&[u8]>>, CodecError> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    decoder.read_info().map_err(|err| png_refusal(&err))
}

/// Why the decoder does not read a PNG: it is malformed.
fn png_refusal(err: &png::DecodingError) -> CodecError {
    CodecError::corrupt(format!("PNG decode: {err}"))
}

/// The layout of a PNG's colour, once its samples are at 8 bits.
///
/// # Errors
///
/// [`CodecError::Corrupt`] for a palette, which the decoder applies.
fn layout_of(color: png::ColorType) -> Result<Layout, CodecError> {
    match color {
        png::ColorType::Grayscale | png::ColorType::GrayscaleAlpha => Ok(Layout::Gray8),
        png::ColorType::Rgb | png::ColorType::Rgba => Ok(Layout::Rgb8),
        png::ColorType::Indexed => Err(CodecError::corrupt("PNG palette not applied")),
    }
}

/// Decode a whole PNG to `layout`, `width` × `height` pixels by its header.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when the image data does not decode to that many
/// pixels.
fn decode_png(bytes: &[u8], layout: Layout, width: u32, height: u32) -> Result<Raster, CodecError> {
    let mut reader = png_reader(bytes)?;
    let mut buf = vec![
        0_u8;
        reader
            .output_buffer_size()
            .ok_or_else(|| CodecError::corrupt("PNG size overflow"))?
    ];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|err| png_refusal(&err))?;
    buf.truncate(info.buffer_size());
    let has_alpha = matches!(
        info.color_type,
        png::ColorType::GrayscaleAlpha | png::ColorType::Rgba
    );
    over_white((width, height), layout, has_alpha, buf)
}

/// A GIF read up to its first frame, whose pixels decode to RGB and alpha.
///
/// Its frame states a size of its own, so the decoder's limit is what holds
/// that to the pixels that may be decoded whole, of four bytes each. The one
/// byte more holds no pixel.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when what comes before the frame is malformed.
fn gif_reader(bytes: &[u8]) -> Result<gif::Decoder<&[u8]>, CodecError> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let most = NonZeroU64::MIN.saturating_add(MAX_RESIDENT_PIXELS.saturating_mul(4));
    options.set_memory_limit(gif::MemoryLimit::Bytes(most));
    options.read_info(bytes).map_err(|err| gif_refusal(&err))
}

/// Why the decoder does not read a GIF: it is malformed.
fn gif_refusal(err: &gif::DecodingError) -> CodecError {
    CodecError::corrupt(format!("GIF decode: {err}"))
}

/// The refusal of a GIF without a picture.
fn no_frame() -> CodecError {
    CodecError::corrupt("GIF decode: there is no frame")
}

/// Decode the first frame of a GIF to `layout`, where it lies on the logical
/// screen, `width` × `height` pixels by its header. What it does not cover is
/// transparent, and so white, and what is outside is not seen.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when there is no frame, or its data does not decode
/// to its size.
fn decode_gif(bytes: &[u8], layout: Layout, width: u32, height: u32) -> Result<Raster, CodecError> {
    let frame = gif_reader(bytes)?
        .into_iter()
        .next()
        .ok_or_else(no_frame)?
        .map_err(|err| gif_refusal(&err))?;
    let drawn = AlphaRaster::new(
        frame.width.into(),
        frame.height.into(),
        layout,
        frame.buffer.into_owned(),
    )?
    .flatten_over_white();
    let mut screen = Raster::zeroed(width, height, layout)?;
    screen.data_mut().fill(u8::MAX);
    let left = u32::from(frame.left).min(width);
    let top = u32::from(frame.top).min(height);
    let seen = CopyRect {
        src_x: 0,
        src_y: 0,
        width: drawn.width().min(width.saturating_sub(left)),
        height: drawn.height().min(height.saturating_sub(top)),
    };
    screen.blit(&drawn, seen, left, top)?;
    Ok(screen)
}

/// Refuse a WebP that is shorter than its header says: the decoder does not
/// miss what comes after the pixels, which may say what their colours are.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when it is.
fn refuse_a_cut_webp(bytes: &[u8]) -> Result<(), CodecError> {
    // The length of what follows it is after the four letters of the first
    // chunk (RIFF).
    let stated = bytes
        .get(4..)
        .and_then(<[u8]>::split_first_chunk)
        .is_some_and(|(length, rest)| {
            usize::try_from(u32::from_le_bytes(*length)).is_ok_and(|length| length <= rest.len())
        });
    if stated {
        Ok(())
    } else {
        Err(CodecError::corrupt(
            "the WebP ends before the length it states, so the file is cut short",
        ))
    }
}

/// A WebP whose header was read.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when that is malformed.
fn webp_reader(bytes: &[u8]) -> Result<WebPDecoder<Cursor<&[u8]>>, CodecError> {
    WebPDecoder::new(Cursor::new(bytes)).map_err(|err| webp_refusal(&err))
}

/// Why the decoder does not read a WebP: it is malformed.
fn webp_refusal(err: &image_webp::DecodingError) -> CodecError {
    CodecError::corrupt(format!("WebP decode: {err}"))
}

/// Decode a WebP, or the first frame of an animated one, to `layout`, `width` ×
/// `height` pixels by its header.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when the image data does not decode to that many
/// pixels.
fn decode_webp(
    bytes: &[u8],
    layout: Layout,
    width: u32,
    height: u32,
) -> Result<Raster, CodecError> {
    let mut decoder = webp_reader(bytes)?;
    let has_alpha = decoder.has_alpha();
    if decoder.is_animated() && !has_alpha {
        // The decoder drops the alpha of what the frame does not cover, and
        // leaves its colour, which is black unless it is told another.
        decoder
            .set_background_color([u8::MAX; 4])
            .map_err(|err| webp_refusal(&err))?;
    }
    let mut buf = vec![
        0_u8;
        decoder
            .output_buffer_size()
            .ok_or_else(|| CodecError::corrupt("WebP size overflow"))?
    ];
    decoder
        .read_image(&mut buf)
        .map_err(|err| webp_refusal(&err))?;
    over_white((width, height), layout, has_alpha, buf)
}

/// The raster of decoded samples of a picture of this size and `layout`, laid
/// over white where it `has_alpha`: IIIF output formats are opaque (jpg) or
/// would just carry the flattening anyway.
///
/// # Errors
///
/// [`CodecError::Raster`] when there are not as many as the size takes.
fn over_white(
    (width, height): (u32, u32),
    layout: Layout,
    has_alpha: bool,
    samples: Vec<u8>,
) -> Result<Raster, CodecError> {
    Ok(if has_alpha {
        AlphaRaster::new(width, height, layout, samples)?.flatten_over_white()
    } else {
        Raster::new(width, height, layout, samples)?
    })
}

/// The bytes of a file that note whether more of them were asked for than there
/// are.
struct Watched<'file> {
    /// The file.
    bytes: Cursor<&'file [u8]>,
    /// Whether its end was met.
    is_cut: &'file Cell<bool>,
}

impl Read for Watched<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.bytes.read(buf)?;
        if read < buf.len() {
            self.is_cut.set(true);
        }
        Ok(read)
    }
}

impl BufRead for Watched<'_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let rest = self.bytes.fill_buf()?;
        if rest.is_empty() {
            self.is_cut.set(true);
        }
        Ok(rest)
    }

    fn consume(&mut self, amount: usize) {
        self.bytes.consume(amount);
    }
}

impl Seek for Watched<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.bytes.seek(pos)
    }
}

/// What the decoders of BMP and PNM are told: the sides of an image are held to
/// the pixels that may be decoded whole, and not each to a length of its own.
fn of_any_side() -> DecoderOptions {
    DecoderOptions::default()
        .set_max_width(usize::MAX)
        .set_max_height(usize::MAX)
}

/// The width and height that the header of a file of this `kind` declares, as
/// its decoder gives them.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when it gives none, or none that an image may have.
fn stated_size(given: Option<(usize, usize)>, kind: &str) -> Result<(u32, u32), CodecError> {
    given
        .and_then(|(width, height)| Some((width.try_into().ok()?, height.try_into().ok()?)))
        .ok_or_else(|| CodecError::corrupt(format!("{kind} headers: no size an image may have")))
}

/// What a decoder says is wrong, which has no words but those for a programmer,
/// and ends each line.
fn said(err: &impl fmt::Debug) -> String {
    format!("{err:?}").trim_end().to_owned()
}

/// The decoder of a BMP, which sets `is_cut` where the file ends too soon.
///
/// It makes black of what is missing from most kinds of BMP, and says nothing.
fn bmp_reader<'file>(bytes: &'file [u8], is_cut: &'file Cell<bool>) -> BmpDecoder<Watched<'file>> {
    let watched = Watched {
        bytes: Cursor::new(bytes),
        is_cut,
    };
    BmpDecoder::new_with_options(watched, of_any_side())
}

/// Why the decoder does not read a BMP: it is cut short, or of a kind that is
/// not read.
fn bmp_refusal(err: &BmpDecoderErrors) -> CodecError {
    if let BmpDecoderErrors::IoErrors(_) = err {
        CodecError::corrupt(format!("BMP decode: {}", said(err)))
    } else {
        outside_the_matrix(
            format_args!("a BMP that is not read: {}", said(err)),
            BMP_INPUT,
        )
    }
}

/// How the pixels of a BMP are stored, which its decoder does not tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StoredBmp {
    /// Bits to a pixel.
    bits: u16,
    /// The number of the compression: 0 is none, 1 and 2 are run lengths of 8
    /// and of 4 bits, and 3 is none, with a mask for each colour.
    compression: u32,
}

impl StoredBmp {
    /// What the header of a BMP says, or nothing where the file ends in it.
    fn read(bytes: &[u8]) -> Option<Self> {
        let (length, header) = bytes.get(14..)?.split_first_chunk()?;
        // The header of 12 bytes has sides of 16 bits, and no compression.
        if u32::from_le_bytes(*length) == 12 {
            let bits = header.get(6..)?.first_chunk()?;
            return Some(Self {
                bits: u16::from_le_bytes(*bits),
                compression: 0,
            });
        }
        let (bits, after) = header.get(10..)?.split_first_chunk()?;
        Some(Self {
            bits: u16::from_le_bytes(*bits),
            compression: u32::from_le_bytes(*after.first_chunk()?),
        })
    }

    /// Refuse one of this `width` that the decoder reads wrongly. It gives
    /// pixels of this `colour`, and calls those of a palette RGB.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] for run lengths, or pixels of 8 bits, without a
    /// palette: the decoder makes black of the first, and moves the samples of
    /// the second. [`CodecError::Unsupported`] for pixels of fewer than 8 bits
    /// in rows that end in padding, which the decoder takes for pixels.
    fn refuse_unread(self, width: u32, colour: Option<ColorSpace>) -> Result<(), CodecError> {
        let is_in_runs = matches!(self.compression, 1 | 2);
        if (is_in_runs || self.bits == 8) && colour != Some(ColorSpace::RGB) {
            return Err(CodecError::corrupt(
                "BMP headers: its pixels need a palette, and it has none",
            ));
        }
        let row = u64::from(width)
            .saturating_mul(self.bits.into())
            .div_ceil(8);
        if self.bits < 8 && !is_in_runs && !row.is_multiple_of(4) {
            return Err(CodecError::Unsupported {
                what: format!(
                    "a BMP of {} bits to a pixel in rows of {row} bytes, which the BMP decoder \
                    reads wrongly unless they are a multiple of 4",
                    self.bits
                ),
                remedy: self.remedy(),
            });
        }
        Ok(())
    }

    /// What makes a pyramid of it.
    ///
    /// `vips` rounds the colours of 5 or 6 bits another way. It takes the
    /// fourth byte of a pixel for alpha, which is alpha only where there is a
    /// mask that says so.
    fn remedy(self) -> Remedy {
        let source = Preparation::of(BMP_INPUT);
        match (self.bits, self.compression) {
            (16, _) | (_, 3) => Remedy::made_plain_first(BMP_INPUT),
            (32, _) => Remedy::commands(source.keeping(3, 4).pyramid()),
            _ => Remedy::commands(source.pyramid()),
        }
    }
}

/// Decode a whole BMP to `layout`, `width` × `height` pixels by its header.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when the image data does not decode to that many
/// pixels, or is cut short.
fn decode_bmp(bytes: &[u8], layout: Layout, width: u32, height: u32) -> Result<Raster, CodecError> {
    let is_cut = Cell::new(false);
    let mut decoder = bmp_reader(bytes, &is_cut);
    let samples = decoder
        .decode()
        .map_err(|err| CodecError::corrupt(format!("BMP decode: {}", said(&err))))?;
    if is_cut.get() {
        return Err(CodecError::corrupt(
            "BMP decode: the file ends before its image data does",
        ));
    }
    let has_alpha = decoder.colorspace() == Some(ColorSpace::RGBA);
    over_white((width, height), layout, has_alpha, samples)
}

/// The decoder of a binary PGM or PPM.
fn pnm_reader(bytes: &[u8]) -> PPMDecoder<ZCursor<&[u8]>> {
    PPMDecoder::new_with_options(ZCursor::new(bytes), of_any_side())
}

/// Why the decoder does not read a PGM or a PPM: it is malformed.
fn pnm_refusal(err: &PPMDecodeErrors) -> CodecError {
    CodecError::corrupt(format!("PNM decode: {}", said(err)))
}

/// Decode a whole PGM or PPM to `layout`, `width` × `height` pixels by its
/// header.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when there are fewer samples than that takes.
fn decode_pnm(bytes: &[u8], layout: Layout, width: u32, height: u32) -> Result<Raster, CodecError> {
    let samples = match pnm_reader(bytes)
        .decode()
        .map_err(|err| pnm_refusal(&err))?
    {
        DecodingResult::U8(samples) => samples,
        DecodingResult::U16(samples) => samples
            .into_iter()
            .map(|sample| {
                let [high, _] = sample.to_be_bytes();
                high
            })
            .collect(),
        _ => {
            return Err(CodecError::corrupt(
                "PNM decode: samples of no whole number",
            ));
        }
    };
    Ok(Raster::new(width, height, layout, samples)?)
}

/// Decode a whole JPEG to `layout`.
///
/// The decoder fills in what is missing from the image data, and says
/// nothing, unless it is strict. A strict one also refuses stray bytes between
/// the segments of the header, which are read past without harm, so it is made
/// strict after the header.
///
/// # Errors
///
/// What the decoder finds wrong, image data that ends early included.
fn decode_jpeg(bytes: &[u8], layout: Layout) -> Result<Vec<u8>, DecodeErrors> {
    let colour = match layout {
        Layout::Gray8 => ColorSpace::Luma,
        Layout::Rgb8 => ColorSpace::RGB,
    };
    let options = DecoderOptions::default().jpeg_set_out_colorspace(colour);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers()?;
    let strict = decoder.options().set_strict_mode(true);
    decoder.set_options(strict);
    decoder.decode()
}

/// Why the image data of a JPEG does not decode.
///
/// The decoder says the same of a file cut short and of one that lacks only
/// its end marker, so they are refused in the same words.
fn undecoded_jpeg(err: &DecodeErrors) -> CodecError {
    if err.is_recoverable_eof() {
        let output = "out.jpg";
        CodecError::Corrupt {
            what: "the JPEG's image data ends before the file says it does, so the file may be \
                cut short, or lack only its end, which can be written without loss"
                .to_owned(),
            remedy: Some(Remedy::words_then_commands(
                "copy it again from its source; only if you have looked at the picture and it is \
                whole",
                Commands::new(
                    JPEG_INPUT,
                    Vec::new(),
                    // The end marker (EOI, ITU-T T.81 B.1.1.3), and nothing else.
                    format!("{{ cat {JPEG_INPUT}; printf '\\377\\331'; }} > {output}"),
                    output,
                ),
            )),
        }
    } else {
        jpeg_refusal(err, "decode")
    }
}

/// Refuse a JPEG whose header alone says that it is not read, in arithmetic
/// coding where it `is_arithmetic`.
///
/// # Errors
///
/// [`CodecError::Unsupported`] when the header gives no height, samples that
/// are not of 8 bits, or two components, which are no colour.
fn refuse_unread(info: &ImageInfo, is_arithmetic: bool) -> Result<(), CodecError> {
    // The height is left to a marker after the first scan (DNL, ITU-T T.81
    // B.2.5). libvips does not read such a file either.
    if info.height == 0 {
        return Err(CodecError::Unsupported {
            what: "a JPEG whose height is not in its header but after its image data (DNL)"
                .to_owned(),
            remedy: Remedy::words("export it again from its source"),
        });
    }
    if info.pixel_density != 8 {
        return Err(outside_as_a_jpeg(
            format_args!("a JPEG of {}-bit samples", info.pixel_density),
            is_arithmetic,
        ));
    }
    if info.components == 2 {
        return Err(outside_as_a_jpeg("a JPEG of 2 components", is_arithmetic));
    }
    Ok(())
}

/// Refuse a JPEG in arithmetic coding that is not read, by its frame header's
/// `marker` and `bits` to a sample, which the decoder does not tell.
///
/// # Errors
///
/// [`CodecError::Unsupported`] when it is lossless, or of 12-bit samples.
fn refuse_unread_arithmetic(marker: u8, bits: u8) -> Result<(), CodecError> {
    match (marker, bits) {
        // The decoder reads one, but neither libjpeg-turbo nor libvips does:
        // nothing says that its pixels are right, and no command converts it.
        (0xCB, _) => Err(CodecError::Unsupported {
            what: "a lossless JPEG in arithmetic coding".to_owned(),
            remedy: Remedy::words("export it again from its source"),
        }),
        // The decoder calls it malformed, which it is not.
        (0xC9 | 0xCA, 12) => Err(outside_as_a_jpeg("a JPEG of 12-bit samples", true)),
        _ => Ok(()),
    }
}

/// The refusal of a JPEG for `what` it is, `in_arithmetic_coding` where it is.
fn outside_as_a_jpeg(what: impl fmt::Display, in_arithmetic_coding: bool) -> CodecError {
    CodecError::Unsupported {
        what: what.to_string(),
        remedy: Remedy::made_plain_first(JPEG_INPUT).of_a_jpeg(in_arithmetic_coding),
    }
}

/// Why the decoder does not read a JPEG, at this `step`: it is of a kind
/// that is not read, or it is malformed.
fn jpeg_refusal(err: &DecodeErrors, step: &str) -> CodecError {
    if let DecodeErrors::Unsupported(_) = err {
        outside_the_matrix(format_args!("a JPEG that is not read: {err}"), JPEG_INPUT)
    } else {
        CodecError::corrupt(format!("JPEG {step}: {err}"))
    }
}

impl Master for SimpleMaster {
    #[inline]
    fn kind(&self) -> MasterKind {
        match self.encoded {
            Encoded::Jpeg(_) => MasterKind::Jpeg,
            Encoded::Png(_) => MasterKind::Png,
            Encoded::Gif(_) => MasterKind::Gif,
            Encoded::Webp(_) => MasterKind::Webp,
            Encoded::Bmp(_) => MasterKind::Bmp,
            Encoded::Pnm(_) => MasterKind::Pnm,
        }
    }

    /// No-op: these decoders run no internal thread pool.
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

    #[inline]
    fn describe(&self) -> ImageDescription {
        // No pyramid, no tiles: sizes lists the one complete size. Honest
        // structure — viewers fall back to whole-image requests.
        self.ladder.describe(None)
    }

    #[inline]
    fn advisories(&self) -> Vec<Advice> {
        if !self.ladder.is_large_with_one_level() {
            return Vec::new();
        }
        let (width, height) = self.dimensions();
        vec![Advice {
            what: format!("untiled {width}×{height} master decodes whole on every request"),
            remedy: self.remedy.clone(),
        }]
    }

    #[inline]
    fn decode_crop(
        &mut self,
        crop: CropRect,
        _output: (NonZeroU32, NonZeroU32),
    ) -> Result<Raster, CodecError> {
        let (width, height) = self.dimensions();
        let raster = match &self.raster {
            Some(raster) => raster,
            None => self.raster.insert(self.encoded.decode(
                self.layout,
                width.get(),
                height.get(),
            )?),
        };
        let mut out = raster.zeroed_like(crop.width.get(), crop.height.get())?;
        out.blit(
            raster,
            CopyRect {
                src_x: crop.x,
                src_y: crop.y,
                width: crop.width.get(),
                height: crop.height.get(),
            },
            0,
            0,
        )?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
