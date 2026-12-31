// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Plain JPEG and PNG masters. Opening one reads its header. They have no
//! pyramid or tiles to exploit, so the first crop decodes the whole image, and
//! every crop is cut from it.
//!
//! `check` advises converting large ones to pyramids; small images are fine
//! here.

use core::num::NonZeroU32;
use std::io;

use super::{
    Advice, CodecError, Commands, Ladder, Master, MasterKind, Preparation, Remedy,
    guard_resident_pixels, outside_the_matrix, sides,
};
use zune_jpeg::{
    ImageInfo, JpegDecoder,
    errors::DecodeErrors,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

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
}

/// The name a command reads a JPEG by.
const JPEG_INPUT: &str = "in.jpg";

/// The name a command reads a PNG by.
const PNG_INPUT: &str = "in.png";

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
        refuse_unread_arithmetic(&bytes)?;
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
        refuse_unread(&info)?;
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
        };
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
fn png_reader(bytes: &[u8]) -> Result<png::Reader<io::Cursor<&[u8]>>, CodecError> {
    let mut decoder = png::Decoder::new(io::Cursor::new(bytes));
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
    // IIIF output formats are opaque (jpg) or would just carry the
    // flattening anyway.
    Ok(if has_alpha {
        AlphaRaster::new(width, height, layout, buf)?.flatten_over_white()
    } else {
        Raster::new(width, height, layout, buf)?
    })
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

/// Refuse a JPEG whose header alone says that it is not read.
///
/// # Errors
///
/// [`CodecError::Unsupported`] when the header gives no height, samples that
/// are not of 8 bits, or two components, which are no colour.
fn refuse_unread(info: &ImageInfo) -> Result<(), CodecError> {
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
        return Err(jpeg_of_depth(info.pixel_density));
    }
    if info.components == 2 {
        return Err(outside_the_matrix("a JPEG of 2 components", JPEG_INPUT));
    }
    Ok(())
}

/// The refusal of a JPEG of samples of so many `bits`, which are not 8.
fn jpeg_of_depth(bits: u8) -> CodecError {
    outside_the_matrix(format_args!("a JPEG of {bits}-bit samples"), JPEG_INPUT)
}

/// Refuse a JPEG in arithmetic coding that is not read, by what the decoder
/// does not tell of its header.
///
/// # Errors
///
/// [`CodecError::Unsupported`] when it is lossless, or of 12-bit samples.
fn refuse_unread_arithmetic(jpeg: &[u8]) -> Result<(), CodecError> {
    match arithmetic_frame(jpeg) {
        // The decoder reads one, but neither libjpeg-turbo nor libvips does:
        // nothing says that its pixels are right, and no command converts it.
        Some((0xCB, _)) => Err(CodecError::Unsupported {
            what: "a lossless JPEG in arithmetic coding".to_owned(),
            remedy: Remedy::words("export it again from its source"),
        }),
        // The decoder calls it malformed, which it is not.
        Some((_, 12)) => Err(jpeg_of_depth(12)),
        _ => Ok(()),
    }
}

/// The marker of the frame header of a JPEG in arithmetic coding (sequential,
/// progressive or lossless), and the bits to a sample it gives (ITU-T T.81,
/// B.2.2). A JPEG in Huffman coding has none.
fn arithmetic_frame(jpeg: &[u8]) -> Option<(u8, u8)> {
    let mut rest = jpeg;
    loop {
        let (&[first, marker, high, low], body) = rest.split_first_chunk()?;
        let next = match (first, marker) {
            (0xFF, 0xC9..=0xCB) => return Some((marker, *body.first()?)),
            // The first scan: the frame header comes before it.
            (0xFF, 0xDA) => return None,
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
