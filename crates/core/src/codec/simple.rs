// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Plain JPEG and PNG masters. Opening one reads its header. They have no
//! pyramid or tiles to exploit, so the first crop decodes the whole image, and
//! every crop is cut from it.
//!
//! `check` advises converting large ones to pyramids; small images are fine
//! here.

extern crate alloc;

use alloc::sync::Arc;
use core::{
    fmt,
    num::{NonZeroU32, NonZeroU64},
};
use std::io;

use super::{
    Advice, CodecError, Commands, Ladder, Master, MasterKind, Orientation, Preparation, Remedy,
    StatedOrientation, advice_on_orientation, frame_header, guard_resident_pixels,
    outside_the_matrix, sides, unread_colour,
};
use zune_jpeg::{
    ImageInfo, JpegDecoder,
    errors::DecodeErrors,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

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
}

/// The name a command reads a JPEG by.
const JPEG_INPUT: &str = "in.jpg";

/// The name a command reads a PNG by.
const PNG_INPUT: &str = "in.png";

impl Encoded {
    /// Decode the whole image to sRGB by `colour`, as `layout`: `width` ×
    /// `height` pixels by its header.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the image data does not decode to that
    /// many pixels, or is cut short.
    fn decode(
        &self,
        colour: &Conversion,
        layout: Layout,
        (width, height): (u32, u32),
    ) -> Result<Raster, CodecError> {
        match self {
            Self::Jpeg(bytes) => {
                let samples =
                    decode_jpeg(bytes, colour.model()).map_err(|err| undecoded_jpeg(&err))?;
                let pixels = colour.to_srgb(Samples::Eight(samples))?;
                Ok(Raster::new(width, height, layout, pixels)?)
            }
            Self::Png(bytes) => decode_png(bytes, colour, layout, (width, height)),
        }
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
        let remedy = if model != Model::Cmyk && conversion.is_kept_by_vips() {
            Remedy::commands(Preparation::of(JPEG_INPUT).pyramid())
        } else {
            Remedy::made_plain_first(JPEG_INPUT)
        }
        .of_a_jpeg(is_arithmetic);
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
) -> Result<png::Reader<io::Cursor<&[u8]>>, CodecError> {
    let mut decoder = png::Decoder::new(io::Cursor::new(bytes));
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

/// Decode a whole PNG to sRGB by `colour`, as `layout`: `width` × `height`
/// pixels by its header.
///
/// The decoder cuts samples of 16 bits to 8, unless they are converted: that is
/// done first.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when the image data does not decode to that many
/// pixels.
fn decode_png(
    bytes: &[u8],
    colour: &Conversion,
    layout: Layout,
    (width, height): (u32, u32),
) -> Result<Raster, CodecError> {
    let transformations = if colour.is_needed() {
        png::Transformations::EXPAND
    } else {
        png::Transformations::normalize_to_color8()
    };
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
    let samples = if info.bit_depth == png::BitDepth::Sixteen {
        let (pairs, _) = buf.as_chunks();
        let samples = pairs.iter().copied().map(u16::from_be_bytes).collect();
        // Both are whole pictures: one is held at a time where it can be.
        drop(buf);
        Samples::Sixteen(samples)
    } else {
        Samples::Eight(buf)
    };
    let pixels = colour.to_srgb(samples)?;
    let has_alpha = matches!(colour.model(), Model::GrayAlpha | Model::RgbAlpha);
    // IIIF output formats are opaque (jpg) or would just carry the
    // flattening anyway.
    Ok(if has_alpha {
        AlphaRaster::new(width, height, layout, pixels)?.flatten_over_white()
    } else {
        Raster::new(width, height, layout, pixels)?
    })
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
    let options = DecoderOptions::default().jpeg_set_out_colorspace(colour);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers()?;
    let strict = decoder.options().set_strict_mode(true);
    decoder.set_options(strict);
    let mut samples = decoder.decode()?;
    if model == Model::Cmyk {
        // Adobe stores the light that each ink leaves, and the decoder gives
        // that as it is.
        for sample in &mut samples {
            *sample = u8::MAX.saturating_sub(*sample);
        }
    }
    Ok(samples)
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
