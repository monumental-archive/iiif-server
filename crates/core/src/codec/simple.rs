// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Masters that are decoded whole.
//!
//! They are a plain JPEG, a PNG, a GIF, a WebP, a BMP and a PNM. Opening one
//! reads its header. They have no pyramid or tiles to exploit, so the first crop
//! decodes the whole image, and every crop is cut from it.
//!
//! A further kind is a signature in `opener`, the function that opens it, and
//! a variant of `Encoded`, which the compiler then asks how to decode.
//!
//! `check` advises converting large ones to pyramids; small images are fine
//! here.

extern crate alloc;

use alloc::sync::Arc;
use core::{
    cell::Cell,
    fmt,
    num::{NonZeroU32, NonZeroU64},
};
use std::io::{self, BufRead, Cursor, Read, Seek, SeekFrom};

use super::{
    Advice, CodecError, Commands, Ladder, Master, MasterKind, Orientation, Preparation, Remedy,
    StatedOrientation, Step, advice_on_orientation, frame_header, guard_resident_pixels,
    outside_the_matrix, sides, unread_colour,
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
    colour::{Conversion, Depth, Engine, Model, Samples, Statement, is_adobe_rgb, read_exif},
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
    /// How its samples become sRGB.
    colour: Conversion,
    /// What it says of the way up it is stored.
    orientation: StatedOrientation,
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
type Opener = fn(Vec<u8>, NonZeroU64, &Engine) -> Result<SimpleMaster, CodecError>;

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
    /// Decode the whole image to sRGB by `colour`, as `layout`: of this `size`
    /// by its header.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the image data does not decode to that
    /// many pixels, or is cut short.
    fn decode(
        &self,
        colour: &Conversion,
        layout: Layout,
        size: (u32, u32),
    ) -> Result<Raster, CodecError> {
        let samples = match self {
            Self::Jpeg(bytes) => Samples::Eight(
                decode_jpeg(bytes, colour.model())
                    .map_err(|err| undecoded_jpeg(&err, Coding::of(bytes)))?,
            ),
            Self::Png(bytes) => decode_png(bytes, colour)?,
            Self::Gif(bytes) => return decode_gif(bytes, colour, layout, size),
            Self::Webp(bytes) => Samples::Eight(stored_samples_of_a_webp(bytes)?),
            Self::Bmp(bytes) => decode_bmp(bytes)?,
            Self::Pnm(bytes) => decode_pnm(bytes)?,
        };
        picture(colour, layout, size, samples)
    }
}

impl SimpleMaster {
    /// Open a plain JPEG master of at most `ceiling` pixels by its header: one
    /// of one component is gray, and one of any other colour is RGB, CMYK and
    /// YCCK among them. `engine` makes what converts it, by its profile, or by
    /// its EXIF block where that says Adobe RGB.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the header is malformed;
    /// [`CodecError::Unsupported`] for a kind of JPEG that is not read, one
    /// whose height is not in its header, or a lossless one of three components
    /// that are not said to be RGB;
    /// [`CodecError::LimitExceeded`] when it declares more pixels than
    /// that.
    #[inline]
    pub fn from_jpeg(
        bytes: Vec<u8>,
        ceiling: NonZeroU64,
        engine: &Engine,
    ) -> Result<Self, CodecError> {
        if let Some((marker, bits)) = frame_header(&bytes) {
            refuse_unread_frame(marker, bits)?;
        }
        let coding = Coding::of(&bytes);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes.as_slice()), options());
        // `decode_headers` accepts kinds of JPEG that `decode` then refuses,
        // and the decoder has no public check for them. Decoding into no
        // buffer runs its own: it reads the headers, refuses those kinds, and
        // only then finds the buffer too small, before any sample. No other
        // outcome says that the kind is read.
        let Err(stop) = decoder.decode_into(&mut []) else {
            return Err(CodecError::corrupt("JPEG has no pixels"));
        };
        let Some(info) = decoder.info() else {
            return Err(jpeg_refusal(&stop, "headers", coding));
        };
        // The header's own facts come first: the decoder calls some of these
        // malformed, or finds them only as it decodes.
        refuse_unread(&info, coding)?;
        if !matches!(stop, DecodeErrors::TooSmallOutput(..)) {
            return Err(jpeg_refusal(&stop, "headers", coding));
        }
        let colour = decoder.input_colorspace();
        // The decoder answers luma and chroma for a file with no marker for its
        // colour, which it gets wrong, and for one whose marker says so. libvips
        // reads the first right, and does not read the second.
        if info.sof.is_lossless() && colour == Some(ColorSpace::YCbCr) {
            let elsewhere = match coding {
                Coding::Huffman | Coding::Arithmetic => " where libjpeg-turbo takes them for RGB",
                Coding::LosslessArithmetic => "",
            };
            return Err(CodecError::Unsupported {
                what: format!(
                    "a lossless JPEG whose three components are not said to be RGB, which the \
                    JPEG decoder takes for luma and chroma{elsewhere}"
                ),
                remedy: coding.remedy(Remedy::commands(Commands::direct(JPEG_INPUT))),
            });
        }
        let model = match colour {
            Some(ColorSpace::Luma) => Model::Gray,
            Some(ColorSpace::CMYK | ColorSpace::YCCK) => Model::Cmyk,
            _ => Model::Rgb,
        };
        let profile = decoder
            .icc_profile()
            .map(|stated| Statement::Profile(stated.into()));
        let by_exif = decoder
            .exif()
            .filter(|block| is_adobe_rgb(block))
            .map(|_| Statement::AdobeRgbByExif);
        let conversion = engine.conversion(profile.into_iter().chain(by_exif), model, Depth::Eight);
        // No test shows that a copy of one in inks has the pixels it is served
        // with.
        let remedy = coding.remedy(if model != Model::Cmyk && conversion.is_kept_by_vips() {
            Remedy::commands(Preparation::of(JPEG_INPUT).pyramid())
        } else {
            Remedy::made_plain_first(JPEG_INPUT)
        });
        let layout = if model == Model::Gray {
            Layout::Gray8
        } else {
            Layout::Rgb8
        };
        let orientation = orientation_in(decoder.exif().map(Vec::as_slice));
        let size = (info.width.into(), info.height.into());
        let opened = Self::opened(
            size,
            ceiling,
            (Encoded::Jpeg(bytes), layout, conversion),
            remedy,
        )?;
        Ok(Self {
            orientation,
            ..opened
        })
    }

    /// Open a PNG master of at most `ceiling` pixels, of any colour type and
    /// depth, by its header: a palette is applied, a 16-bit sample is its high
    /// byte, and alpha is composited over white. `engine` makes what converts
    /// it, by what its chunks say of its colours.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when what comes before the image data is
    /// malformed; [`CodecError::LimitExceeded`] when it declares more pixels
    /// than that.
    #[inline]
    pub fn from_png(
        bytes: Vec<u8>,
        ceiling: NonZeroU64,
        engine: &Engine,
    ) -> Result<Self, CodecError> {
        let (size, layout, conversion, orientation, remedy) = {
            let reader = png_reader(&bytes, png::Transformations::normalize_to_color8())?;
            let info = reader.info();
            if info.color_type == png::ColorType::Indexed && info.palette.is_none() {
                return Err(CodecError::corrupt(
                    "PNG headers: an indexed image has no palette",
                ));
            }
            let (color, _) = reader.output_color_type();
            let (layout, model) = layout_of(color)?;
            let depth = if info.bit_depth == png::BitDepth::Sixteen {
                Depth::Sixteen
            } else {
                Depth::Eight
            };
            let conversion = engine.conversion(statements_of_a_png(info), model, depth);
            // The commands lay alpha over white before the colours are
            // converted, and the server after.
            let is_opaque = matches!(model, Model::Gray | Model::Rgb);
            let is_kept = conversion.is_kept_by_vips() && (is_opaque || !conversion.is_needed());
            let remedy = if is_kept {
                Remedy::commands(preparation_of_a_png(info).pyramid())
            } else {
                Remedy::made_plain_first(PNG_INPUT)
            };
            let orientation = orientation_in(info.exif_metadata.as_deref());
            (info.size(), layout, conversion, orientation, remedy)
        };
        let opened = Self::opened(
            size,
            ceiling,
            (Encoded::Png(bytes), layout, conversion),
            remedy,
        )?;
        Ok(Self {
            orientation,
            ..opened
        })
    }

    /// Open a GIF master of at most `ceiling` pixels by its header and that of
    /// its first frame, which is the picture. A palette is colour, whatever is
    /// in it. `engine` makes what converts it, by its profile.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when what comes before the first frame's pixels
    /// is malformed, or there is no frame; [`CodecError::LimitExceeded`] when
    /// it declares too many pixels, or its frame does.
    #[inline]
    pub fn from_gif(
        bytes: Vec<u8>,
        ceiling: NonZeroU64,
        engine: &Engine,
    ) -> Result<Self, CodecError> {
        let (size, conversion, remedy) = {
            let mut reader = gif_reader(&bytes)?;
            let screen = (reader.width(), reader.height());
            let conversion = by_profile(engine, reader.icc_profile(), Model::RgbAlpha);
            let frame = reader
                .next_frame_info()
                .map_err(|err| gif_refusal(&err))?
                .ok_or_else(no_frame)?;
            // `vips` paints what the frame leaves bare in a colour of its own.
            let is_covered =
                (frame.left, frame.top) == (0, 0) && (frame.width, frame.height) == screen;
            // It does not read the profile either.
            let remedy = if is_covered && !conversion.is_needed() {
                let is_keyed = frame.transparent.is_some();
                Remedy::commands(Preparation::of(GIF_INPUT).over_white(is_keyed, 8).pyramid())
            } else {
                Remedy::made_plain_first(GIF_INPUT)
            };
            // The frame is decoded whole too, and may be larger than the screen.
            let drawn = (frame.width.into(), frame.height.into());
            guard_resident_pixels(drawn, ceiling, &remedy)?;
            ((screen.0.into(), screen.1.into()), conversion, remedy)
        };
        Self::opened(
            size,
            ceiling,
            (Encoded::Gif(bytes), Layout::Rgb8, conversion),
            remedy,
        )
    }

    /// Open a WebP master of at most `ceiling` pixels, lossy or lossless, by
    /// its header. The first frame of an animation is the picture. `engine`
    /// makes what converts it, by its profile, and its EXIF block says which
    /// way up it is stored.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the header is malformed, or the file is
    /// shorter than it says; [`CodecError::LimitExceeded`] when it declares too
    /// many pixels.
    #[inline]
    pub fn from_webp(
        bytes: Vec<u8>,
        ceiling: NonZeroU64,
        engine: &Engine,
    ) -> Result<Self, CodecError> {
        refuse_a_cut_webp(&bytes)?;
        let (size, conversion, orientation, remedy) = {
            let mut decoder = webp_reader(&bytes)?;
            let has_alpha = decoder.has_alpha();
            let model = if has_alpha {
                Model::RgbAlpha
            } else {
                Model::Rgb
            };
            let profile = decoder.icc_profile().map_err(|err| webp_refusal(&err))?;
            let conversion = by_profile(engine, profile.as_deref(), model);
            // `vips` gives such an animation alpha or none by all its frames,
            // and `vips flatten` takes the last colour of one with none.
            let is_told_apart = has_alpha || !decoder.is_animated();
            // The commands lay alpha over white before the colours are
            // converted, and the server after.
            let is_kept = is_told_apart && !(has_alpha && conversion.is_needed());
            let remedy = if is_kept {
                let source = Preparation::of(WEBP_INPUT);
                Remedy::commands(source.over_white(has_alpha, 8).pyramid())
            } else {
                Remedy::made_plain_first(WEBP_INPUT)
            };
            let exif = decoder.exif_metadata().map_err(|err| webp_refusal(&err))?;
            // Many programs start the block as in a JPEG, though the format has
            // it alone.
            let block = exif
                .as_deref()
                .map(|held| held.strip_prefix(b"Exif\0\0").unwrap_or(held));
            let size = decoder.dimensions();
            (size, conversion, orientation_in(block), remedy)
        };
        Ok(Self {
            orientation,
            ..Self::opened(
                size,
                ceiling,
                (Encoded::Webp(bytes), Layout::Rgb8, conversion),
                remedy,
            )?
        })
    }

    /// Open a BMP master of at most `ceiling` pixels by its header. A palette
    /// is applied. `engine` makes what converts it, by the profile in it.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the file ends in its header, or has pixels
    /// that need a palette and none, or lacks the profile it says is in it;
    /// [`CodecError::Unsupported`] for a kind of BMP that is not read, or that
    /// the decoder reads wrongly; [`CodecError::LimitExceeded`] when it declares
    /// too many pixels.
    #[inline]
    pub fn from_bmp(
        bytes: Vec<u8>,
        ceiling: NonZeroU64,
        engine: &Engine,
    ) -> Result<Self, CodecError> {
        let (size, conversion, stored) = {
            let is_cut = Cell::new(false);
            let mut decoder = bmp_reader(&bytes, &is_cut);
            decoder.decode_headers().map_err(|err| bmp_refusal(&err))?;
            let size = stated_size(decoder.dimensions(), "BMP")?;
            let stored = StoredBmp::read(&bytes)
                .ok_or_else(|| CodecError::corrupt("BMP headers: the file ends in them"))?;
            let colour = decoder.colorspace();
            stored.refuse_unread(size.0, colour)?;
            let profile = decoder.icc_profile().map(Vec::as_slice);
            if stored.has_profile && profile.is_none() {
                return Err(CodecError::corrupt(
                    "BMP headers: the profile that they say is in the file is not there",
                ));
            }
            let model = if colour == Some(ColorSpace::RGBA) {
                Model::RgbAlpha
            } else {
                Model::Rgb
            };
            (size, by_profile(engine, profile, model), stored)
        };
        let remedy = stored.remedy();
        Self::opened(
            size,
            ceiling,
            (Encoded::Bmp(bytes), Layout::Rgb8, conversion),
            remedy,
        )
    }

    /// Open a binary PGM or PPM master of at most `ceiling` pixels by its
    /// header: a sample of more than 8 bits is its high byte, once the largest
    /// that the file may hold is white. It has nothing that says what its
    /// colours are.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the header is malformed;
    /// [`CodecError::LimitExceeded`] when it declares too many pixels.
    #[inline]
    pub fn from_pnm(
        bytes: Vec<u8>,
        ceiling: NonZeroU64,
        engine: &Engine,
    ) -> Result<Self, CodecError> {
        let (size, layout, conversion, remedy) = {
            let mut decoder = pnm_reader(&bytes);
            decoder.decode_headers().map_err(|err| pnm_refusal(&err))?;
            let (layout, model) = if decoder.colorspace() == Some(ColorSpace::Luma) {
                (Layout::Gray8, Model::Gray)
            } else {
                (Layout::Rgb8, Model::Rgb)
            };
            // `vips` does not scale the samples by the largest.
            let remedy = if matches!(decoder.max_value(), Some(255 | u16::MAX)) {
                Remedy::commands(Commands::direct(PNM_INPUT))
            } else {
                Remedy::made_plain_first(PNM_INPUT)
            };
            let size = stated_size(decoder.dimensions(), "PNM")?;
            // Nothing is converted, so the depth is not asked.
            (size, layout, by_profile(engine, None, model), remedy)
        };
        Self::opened(
            size,
            ceiling,
            (Encoded::Pnm(bytes), layout, conversion),
            remedy,
        )
    }

    /// What its file says of the way up it is stored.
    pub(super) const fn stated_orientation(&self) -> &StatedOrientation {
        &self.orientation
    }

    /// The master of a file whose header declares `width` × `height` pixels,
    /// which decodes to `layout` by `colour`, and which `remedy` makes a pyramid
    /// of.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when there are none;
    /// [`CodecError::LimitExceeded`] when they are more than `ceiling`.
    fn opened(
        (width, height): (u32, u32),
        ceiling: NonZeroU64,
        (encoded, layout, colour): (Encoded, Layout, Conversion),
        remedy: Remedy,
    ) -> Result<Self, CodecError> {
        let size = sides(width, height)?;
        guard_resident_pixels((width, height), ceiling, &remedy)?;
        Ok(Self {
            ladder: Ladder::new(size),
            encoded,
            layout,
            colour,
            orientation: Ok(None),
            remedy,
            raster: None,
        })
    }
}

/// What converts samples of 8 bits and a `model` by the ICC `profile` of their
/// file, where it has one.
fn by_profile(engine: &Engine, profile: Option<&[u8]>, model: Model) -> Conversion {
    let stated = profile.map(|bytes| Statement::Profile(bytes.into()));
    engine.conversion(stated, model, Depth::Eight)
}

/// The picture of this size that decoded `samples` are, in sRGB by `colour`,
/// and then over white where they have alpha: IIIF output formats are opaque
/// (jpg) or would just carry the flattening anyway.
///
/// # Errors
///
/// [`CodecError::Raster`] when there are not as many as the size takes, and
/// those of [`Conversion::to_srgb`].
fn picture(
    colour: &Conversion,
    layout: Layout,
    (width, height): (u32, u32),
    samples: Samples,
) -> Result<Raster, CodecError> {
    let pixels = colour.to_srgb(samples)?;
    let has_alpha = matches!(colour.model(), Model::GrayAlpha | Model::RgbAlpha);
    Ok(if has_alpha {
        AlphaRaster::new(width, height, layout, pixels)?.flatten_over_white()
    } else {
        Raster::new(width, height, layout, pixels)?
    })
}

/// What a master's EXIF `block`, where it has one, says of the way up it is
/// stored.
fn orientation_in(block: Option<&[u8]>) -> StatedOrientation {
    let Some(raw) = block else {
        return Ok(None);
    };
    let exif = read_exif(raw).map_err(|err| err.to_string())?;
    let Some(field) = exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY) else {
        return Ok(None);
    };
    let value = field.value.get_uint(0).ok_or("it is not a whole number")?;
    Orientation::stated(value)
}

/// What a PNG says of its colours, what counts most first (PNG, third edition,
/// 4.3).
///
/// Chromaticities with no gamma beside them say nothing of the samples.
fn statements_of_a_png(info: &png::Info<'_>) -> Vec<Statement> {
    let code_points = info
        .coding_independent_code_points
        .map(|stated| Statement::CodePoints {
            primaries: stated.color_primaries,
            transfer: stated.transfer_function,
            is_full_range: stated.is_video_full_range_image,
        });
    let profile = info
        .icc_profile
        .as_ref()
        .map(|stated| Statement::Profile(Arc::from(stated.as_ref())));
    let by_name = info.srgb.map(|_| Statement::Srgb);
    let gamma = info.gama_chunk.map(|stated| Statement::Gamma {
        gamma: stated.into_scaled(),
        chromaticities: info.chrm_chunk.map(|held| {
            [held.white, held.red, held.green, held.blue]
                .map(|(x, y)| (x.into_scaled(), y.into_scaled()))
        }),
    });
    [code_points, profile, by_name, gamma]
        .into_iter()
        .flatten()
        .collect()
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

/// A PNG read up to its image data, whose samples decode by `transformations`.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when what comes before the image data is malformed.
fn png_reader(
    bytes: &[u8],
    transformations: png::Transformations,
) -> Result<png::Reader<Cursor<&[u8]>>, CodecError> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(transformations);
    decoder.read_info().map_err(|err| png_refusal(&err))
}

/// Why the decoder does not read a PNG: it is malformed.
fn png_refusal(err: &png::DecodingError) -> CodecError {
    CodecError::corrupt(format!("PNG decode: {err}"))
}

/// The layout of a PNG's colour, and what its samples are, once any palette is
/// applied.
///
/// # Errors
///
/// [`CodecError::Corrupt`] for a palette, which the decoder applies.
fn layout_of(color: png::ColorType) -> Result<(Layout, Model), CodecError> {
    match color {
        png::ColorType::Grayscale => Ok((Layout::Gray8, Model::Gray)),
        png::ColorType::GrayscaleAlpha => Ok((Layout::Gray8, Model::GrayAlpha)),
        png::ColorType::Rgb => Ok((Layout::Rgb8, Model::Rgb)),
        png::ColorType::Rgba => Ok((Layout::Rgb8, Model::RgbAlpha)),
        png::ColorType::Indexed => Err(CodecError::corrupt("PNG palette not applied")),
    }
}

/// The samples of a whole PNG, which `colour` converts.
///
/// The decoder cuts samples of 16 bits to 8, unless they are converted: that is
/// done first.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when the image data does not decode.
fn decode_png(bytes: &[u8], colour: &Conversion) -> Result<Samples, CodecError> {
    let transformations = if colour.is_needed() {
        png::Transformations::EXPAND
    } else {
        png::Transformations::normalize_to_color8()
    };
    let (depth, buf) = decode_png_by(bytes, transformations)?;
    Ok(if depth == png::BitDepth::Sixteen {
        let (pairs, _) = buf.as_chunks();
        let samples = pairs.iter().copied().map(u16::from_be_bytes).collect();
        // Both are whole pictures: one is held at a time where it can be.
        drop(buf);
        Samples::Sixteen(samples)
    } else {
        Samples::Eight(buf)
    })
}

/// The bytes of a whole PNG's samples, decoded by `transformations`, and how
/// many bits each sample then has.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when it does not decode.
fn decode_png_by(
    bytes: &[u8],
    transformations: png::Transformations,
) -> Result<(png::BitDepth, Vec<u8>), CodecError> {
    let mut reader = png_reader(bytes, transformations)?;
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
    Ok((info.bit_depth, buf))
}

/// The samples of a `png` as they are stored: those of each pixel together,
/// row after row.
///
/// Their colours are not converted, and they are not turned or laid over white.
/// One of 16 bits is two bytes, the high one first, and one of fewer than 8 is
/// widened to 8. A palette is applied, and a transparent colour is a sample of
/// alpha.
///
/// It is what the decoder is judged by, and no part of serving a master.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when it does not decode.
#[inline]
pub fn stored_samples_of_a_png(png: &[u8]) -> Result<Vec<u8>, CodecError> {
    decode_png_by(png, png::Transformations::EXPAND).map(|(_, samples)| samples)
}

/// A GIF read up to its first frame, whose pixels decode to RGB and alpha.
///
/// No limit is set: a frame past the ceiling is refused when the master is
/// opened.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when what comes before the frame is malformed.
fn gif_reader(bytes: &[u8]) -> Result<gif::Decoder<&[u8]>, CodecError> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    options.set_memory_limit(gif::MemoryLimit::Unlimited);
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

/// Decode the first frame of a GIF to sRGB by `colour`, as `layout`, where it
/// lies on the logical screen, `width` × `height` pixels by its header. What it
/// does not cover is transparent, and so white, and what is outside is not
/// seen.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when there is no frame, or its data does not decode
/// to its size.
fn decode_gif(
    bytes: &[u8],
    colour: &Conversion,
    layout: Layout,
    (width, height): (u32, u32),
) -> Result<Raster, CodecError> {
    let frame = gif_reader(bytes)?
        .into_iter()
        .next()
        .ok_or_else(no_frame)?
        .map_err(|err| gif_refusal(&err))?;
    let size = (frame.width.into(), frame.height.into());
    let samples = Samples::Eight(frame.buffer.into_owned());
    let drawn = picture(colour, layout, size, samples)?;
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
            usize::try_from(u32::from_le_bytes(*length))
                .is_ok_and(|bytes_after| bytes_after <= rest.len())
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
    let mut decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(|err| webp_refusal(&err))?;
    // It makes room for as much as a chunk says it holds, which is no more than
    // the file does.
    decoder.set_memory_limit(bytes.len());
    Ok(decoder)
}

/// Why the decoder does not read a WebP: it is malformed.
fn webp_refusal(err: &image_webp::DecodingError) -> CodecError {
    CodecError::corrupt(format!("WebP decode: {err}"))
}

/// The samples of a `webp`, or of the first frame of an animated one, as they
/// are stored.
///
/// They are red, green and blue, and alpha where the file has it, those of each
/// pixel together, row after row: before any conversion of colours, not turned
/// and not laid over white.
///
/// A master is served from them, and the decoder is judged by them.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when it does not decode.
#[inline]
pub fn stored_samples_of_a_webp(webp: &[u8]) -> Result<Vec<u8>, CodecError> {
    let mut decoder = webp_reader(webp)?;
    if decoder.is_animated() && !decoder.has_alpha() {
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
    Ok(buf)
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

/// What every `zune` decoder is told: a side may be as long as a header can
/// state, so that the ceiling on pixels alone says how large a master may be.
/// They refuse one of more than 16,384 otherwise.
fn options() -> DecoderOptions {
    let longest = usize::try_from(u32::MAX).unwrap_or(usize::MAX);
    DecoderOptions::default()
        .set_max_width(longest)
        .set_max_height(longest)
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
    BmpDecoder::new_with_options(watched, options())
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
    /// Whether the header says that a profile is in the file.
    has_profile: bool,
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
                has_profile: false,
            });
        }
        let (bits, after) = header.get(10..)?.split_first_chunk()?;
        Some(Self {
            bits: u16::from_le_bytes(*bits),
            compression: u32::from_le_bytes(*after.first_chunk()?),
            // The type of its colour space, in the longest header alone.
            has_profile: u32::from_le_bytes(*length) == 124 && header.get(52..56) == Some(b"DEBM"),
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

/// The samples of a whole BMP.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when the image data does not decode, or is cut short.
fn decode_bmp(bytes: &[u8]) -> Result<Samples, CodecError> {
    let is_cut = Cell::new(false);
    let mut decoder = bmp_reader(bytes, &is_cut);
    decoder.decode_headers().map_err(|err| bmp_refusal(&err))?;
    // The decoder looks for a profile wherever the longest header points, and
    // most of those have none.
    is_cut.set(false);
    let samples = decoder
        .decode()
        .map_err(|err| CodecError::corrupt(format!("BMP decode: {}", said(&err))))?;
    if is_cut.get() {
        return Err(CodecError::corrupt(
            "BMP decode: the file ends before its image data does",
        ));
    }
    Ok(Samples::Eight(samples))
}

/// The decoder of a binary PGM or PPM.
fn pnm_reader(bytes: &[u8]) -> PPMDecoder<ZCursor<&[u8]>> {
    PPMDecoder::new_with_options(ZCursor::new(bytes), options())
}

/// Why the decoder does not read a PGM or a PPM: it is malformed.
fn pnm_refusal(err: &PPMDecodeErrors) -> CodecError {
    CodecError::corrupt(format!("PNM decode: {}", said(err)))
}

/// The samples of a whole PGM or PPM.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when there are fewer than its header says.
fn decode_pnm(bytes: &[u8]) -> Result<Samples, CodecError> {
    let decoded = pnm_reader(bytes)
        .decode()
        .map_err(|err| pnm_refusal(&err))?;
    if let DecodingResult::U16(samples) = decoded {
        return Ok(Samples::Sixteen(samples));
    }
    let DecodingResult::U8(samples) = decoded else {
        return Err(CodecError::corrupt(
            "PNM decode: samples of no whole number",
        ));
    };
    Ok(Samples::Eight(samples))
}

/// Decode a whole JPEG to samples of a `model`.
///
/// The decoder fills in what is missing from the image data, and says
/// nothing, unless it is strict. A strict one also refuses stray bytes between
/// the segments of the header, which are read past without harm, so it is made
/// strict after the header.
///
/// # Errors
///
/// What the decoder finds wrong, image data that ends early included.
fn decode_jpeg(bytes: &[u8], model: Model) -> Result<Vec<u8>, DecodeErrors> {
    let colour = match model {
        Model::Gray | Model::GrayAlpha => ColorSpace::Luma,
        Model::Rgb | Model::RgbAlpha => ColorSpace::RGB,
        Model::Cmyk => ColorSpace::CMYK,
    };
    let mut samples = decode_jpeg_in(bytes, |_| colour)?;
    if model == Model::Cmyk {
        // Adobe stores the light that each ink leaves, and the decoder gives
        // that as it is.
        for sample in &mut samples {
            *sample = u8::MAX.saturating_sub(*sample);
        }
    }
    Ok(samples)
}

/// Every sample of a JPEG in the colour space that `chosen` makes of the file's
/// own.
///
/// # Errors
///
/// As [`decode_jpeg`].
fn decode_jpeg_in(
    bytes: &[u8],
    chosen: impl FnOnce(ColorSpace) -> ColorSpace,
) -> Result<Vec<u8>, DecodeErrors> {
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options());
    decoder.decode_headers()?;
    let strict = decoder.options().set_strict_mode(true);
    let in_colour = decoder
        .input_colorspace()
        .map_or(strict, |own| strict.jpeg_set_out_colorspace(chosen(own)));
    decoder.set_options(in_colour);
    decoder.decode()
}

/// The components of a `jpeg` as they are stored: a sample of each for every
/// pixel, row after row, before any conversion of colours and not turned. One
/// that is subsampled is enlarged.
///
/// It is what the decoder is judged by, and no part of serving a master.
///
/// # Errors
///
/// [`CodecError::Corrupt`] or [`CodecError::Unsupported`] when it does not
/// decode.
#[inline]
pub fn stored_components(jpeg: &[u8]) -> Result<Vec<u8>, CodecError> {
    decode_jpeg_in(jpeg, |own| own).map_err(|err| undecoded_jpeg(&err, Coding::of(jpeg)))
}

/// Why the image data of a JPEG in this `coding` does not decode.
///
/// The decoder says the same of a file cut short and of one that lacks only
/// its end marker, so they are refused in the same words.
fn undecoded_jpeg(err: &DecodeErrors, coding: Coding) -> CodecError {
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
                    Step::Line {
                        line: format!("{{ cat {JPEG_INPUT}; printf '\\377\\331'; }} > {output}"),
                        does: "write a copy of it with the two bytes FF D9 after its last",
                    },
                    output,
                ),
            )),
        }
    } else {
        jpeg_refusal(err, "decode", coding)
    }
}

/// Refuse a JPEG in this `coding` whose header alone says that it is not read.
///
/// # Errors
///
/// [`CodecError::Unsupported`] when the header gives no height, samples that
/// are not of 8 bits, or two components, which are no colour.
fn refuse_unread(info: &ImageInfo, coding: Coding) -> Result<(), CodecError> {
    // The height is left to a marker after the first scan (DNL, ITU-T T.81
    // B.2.5). libvips does not read such a file either.
    if info.height == 0 {
        return Err(CodecError::Unsupported {
            what: "a JPEG whose height is not in its header but after its image data (DNL)"
                .to_owned(),
            remedy: Remedy::words(EXPORTED_AGAIN),
        });
    }
    if info.pixel_density != 8 {
        return Err(outside_as_a_jpeg(
            format_args!("a JPEG of {}-bit samples", info.pixel_density),
            coding,
        ));
    }
    if info.components == 2 {
        return Err(outside_as_a_jpeg("a JPEG of 2 components", coding));
    }
    Ok(())
}

/// Refuse a JPEG of a kind that is not read, by its frame header's `marker` and
/// `bits` to a sample. No test shows a command that converts one.
///
/// # Errors
///
/// [`CodecError::Unsupported`] when it is hierarchical, or of 12-bit samples in
/// a coding that has them.
fn refuse_unread_frame(marker: u8, bits: u8) -> Result<(), CodecError> {
    let what = match (marker, bits) {
        (0xC5..=0xC7 | 0xCD..=0xCF | 0xDE, _) => "a hierarchical JPEG",
        // The decoder calls one in arithmetic coding malformed, which it is not.
        (0xC1..=0xC3 | 0xC9..=0xCB, 12) => "a JPEG of 12-bit samples",
        _ => return Ok(()),
    };
    Err(CodecError::Unsupported {
        what: what.to_owned(),
        remedy: Remedy::words(EXPORTED_AGAIN),
    })
}

/// What is told of a JPEG that no command converts.
const EXPORTED_AGAIN: &str = "export it again from its source";

/// How the image data of a JPEG is coded, as far as it decides which commands
/// read the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Coding {
    /// In Huffman coding.
    Huffman,
    /// In arithmetic coding, with loss.
    Arithmetic,
    /// In arithmetic coding, without loss, which `vips` does not read.
    LosslessArithmetic,
}

impl Coding {
    /// The coding of a `jpeg`, by the marker of its frame header (ITU-T T.81,
    /// Table B.1).
    fn of(jpeg: &[u8]) -> Self {
        match frame_header(jpeg) {
            Some((0xC9 | 0xCA, _)) => Self::Arithmetic,
            Some((0xCB, _)) => Self::LosslessArithmetic,
            _ => Self::Huffman,
        }
    }

    /// What a JPEG in this coding is told, where one that every build of `vips`
    /// reads is told `remedy`.
    fn remedy(self, remedy: Remedy) -> Remedy {
        match self {
            Self::Huffman => remedy.of_a_jpeg(false),
            Self::Arithmetic => remedy.of_a_jpeg(true),
            Self::LosslessArithmetic => Remedy::words(EXPORTED_AGAIN),
        }
    }
}

/// The refusal of a JPEG in this `coding` for `what` it is.
fn outside_as_a_jpeg(what: impl fmt::Display, coding: Coding) -> CodecError {
    CodecError::Unsupported {
        what: what.to_string(),
        remedy: coding.remedy(Remedy::made_plain_first(JPEG_INPUT)),
    }
}

/// Why the decoder does not read a JPEG in this `coding`, at this `step`: it is
/// of a kind that is not read, or it is malformed.
fn jpeg_refusal(err: &DecodeErrors, step: &str, coding: Coding) -> CodecError {
    if let DecodeErrors::Unsupported(_) = err {
        outside_as_a_jpeg(format_args!("a JPEG that is not read: {err}"), coding)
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
        let mut advice: Vec<_> = unread_colour(&self.colour)
            .into_iter()
            .chain(advice_on_orientation(&self.orientation))
            .collect();
        if self.ladder.is_large_with_one_level() {
            let (width, height) = self.dimensions();
            advice.push(Advice {
                what: format!("untiled {width}×{height} master decodes whole on every request"),
                remedy: self.remedy.clone(),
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
        _output: (NonZeroU32, NonZeroU32),
    ) -> Result<Raster, CodecError> {
        let (width, height) = self.dimensions();
        let raster = match &self.raster {
            Some(raster) => raster,
            None => self.raster.insert(self.encoded.decode(
                &self.colour,
                self.layout,
                (width.get(), height.get()),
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
