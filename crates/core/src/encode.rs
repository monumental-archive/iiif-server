// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Output encoders: the complete spec table.
//!
//! `jpg`/`png` are the level-2 core; `tif`, `gif`, `jp2` (lossless), `pdf`
//! (hand-rolled single-image wrapper), and `webp` (lossless — the one
//! documented asterisk, which its encoder explains) complete it.

extern crate alloc;

use alloc::borrow::Cow;
use core::{error::Error, fmt, iter, str::FromStr};
use std::{
    collections::{HashMap, hash_map::Entry},
    io,
};

use color_quant::NeuQuant;
use num_traits::cast::ToPrimitive as _;

use crate::{
    grammar::Format,
    image::{Layout, Picture, Raster},
};

/// Encoder failure. Client-caused cases (dimensions beyond a format's
/// limits) are 400s; the rest are internal.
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
pub enum EncodeError {
    /// The output dimensions exceed what the format can represent (JPEG
    /// caps at 65535 per side).
    DimensionsBeyondFormat {
        /// The format whose ceiling was exceeded.
        format: Format,
        /// Requested output width.
        width: u32,
        /// Requested output height.
        height: u32,
    },
    /// Internal encoder failure.
    Internal(String),
}

impl fmt::Display for EncodeError {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DimensionsBeyondFormat {
                format,
                width,
                height,
            } => {
                write!(f, "{width}×{height} exceeds what {format} can represent")
            }
            Self::Internal(msg) => write!(f, "encoder failure: {msg}"),
        }
    }
}

impl Error for EncodeError {}

/// How close a JPEG is to its picture, against the bytes it takes: a whole
/// number from 1, the fewest bytes, to 100, the closest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JpegQuality(u8);

impl JpegQuality {
    /// The quality of a server that is told no other.
    pub const DEFAULT: Self = Self(85);

    /// The quality `number` gives, or `None` where the encoder has no such
    /// quality.
    #[must_use = "a number the encoder does not have is told by the `None` alone"]
    #[inline]
    pub fn new(number: u8) -> Option<Self> {
        (1..=100).contains(&number).then_some(Self(number))
    }

    /// This quality where the bytes of an answer in `format` depend on it: a
    /// JPEG, and a PDF, which holds one.
    #[must_use = "this only says whether the bytes depend on the quality, and sets nothing"]
    #[inline]
    pub const fn applied_to(self, format: Format) -> Option<Self> {
        match format {
            Format::Jpg | Format::Pdf => Some(self),
            Format::Png | Format::Tif | Format::Gif | Format::Webp | Format::Jp2 => None,
        }
    }
}

impl fmt::Display for JpegQuality {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for JpegQuality {
    type Err = &'static str;

    #[inline]
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse()
            .ok()
            .and_then(Self::new)
            .ok_or("not a whole number from 1 to 100")
    }
}

/// Encode a picture in the requested format, a JPEG at `jpeg_quality`. PNG
/// and WebP keep its alpha; the other formats are opaque here, and take it
/// composited over white.
///
/// # Errors
///
/// See [`EncodeError`]; every format succeeds for any picture within the
/// format's own representational limits.
#[inline]
#[expect(
    clippy::module_name_repetitions,
    reason = "`encode::encode(picture, format, …)` is how this reads at the \
          call site, and the module is the noun while the function is \
          the verb. Renaming the verb to avoid the noun would make both \
          worse."
)]
pub fn encode(
    picture: &Picture,
    format: Format,
    jpeg_quality: JpegQuality,
) -> Result<Vec<u8>, EncodeError> {
    match format {
        Format::Jpg => encode_jpeg(&opaque(picture), jpeg_quality),
        Format::Png => encode_png(picture),
        Format::Tif => encode_tiff(&opaque(picture)),
        Format::Gif => encode_gif(&opaque(picture)),
        Format::Webp => encode_webp(picture),
        Format::Jp2 => encode_jp2(&opaque(picture)),
        Format::Pdf => encode_pdf(&opaque(picture), jpeg_quality),
    }
}

/// The picture with any alpha composited over white, for the formats that
/// are opaque. One that is already opaque is lent, not copied.
fn opaque(picture: &Picture) -> Cow<'_, Raster> {
    match picture {
        Picture::Opaque(raster) => Cow::Borrowed(raster),
        Picture::Alpha(raster) => Cow::Owned(raster.flatten_over_white()),
    }
}

/// The raster's width and height, for a format that stores each in 16 bits.
///
/// # Errors
///
/// [`EncodeError::DimensionsBeyondFormat`] when either exceeds `u16::MAX`.
fn sides_in_u16(raster: &Raster, format: Format) -> Result<(u16, u16), EncodeError> {
    let (width, height) = (raster.width(), raster.height());
    let (Ok(narrow_width), Ok(narrow_height)) = (u16::try_from(width), u16::try_from(height))
    else {
        return Err(EncodeError::DimensionsBeyondFormat {
            format,
            width,
            height,
        });
    };
    Ok((narrow_width, narrow_height))
}

/// Encode as an uncompressed TIFF.
///
/// # Errors
///
/// [`EncodeError::Internal`] if the TIFF writer rejects the buffer or the
/// dimensions.
fn encode_tiff(raster: &Raster) -> Result<Vec<u8>, EncodeError> {
    use tiff::encoder::{TiffEncoder, colortype};
    let mut cursor = io::Cursor::new(Vec::new());
    {
        let mut encoder =
            TiffEncoder::new(&mut cursor).map_err(|err| EncodeError::Internal(err.to_string()))?;
        let (width, height, data) = (raster.width(), raster.height(), raster.data());
        match raster.layout() {
            Layout::Gray8 => encoder.write_image::<colortype::Gray8>(width, height, data),
            Layout::Rgb8 => encoder.write_image::<colortype::RGB8>(width, height, data),
        }
        .map_err(|err| EncodeError::Internal(err.to_string()))?;
    }
    Ok(cursor.into_inner())
}

/// Colours a GIF palette holds.
const PALETTE_COLOURS: usize = 256;

/// The most pixels a GIF's palette is learned from, 512 by 512: learning
/// from every pixel of a large picture takes most of a minute, for a palette
/// that is as close to it.
const PALETTE_SAMPLE: usize = 0x0004_0000;

/// The fraction of the golden ratio, of 2^32.
const GOLDEN_STEP: u32 = 0x9E37_79B9;

/// Encode as a palettized GIF.
///
/// A picture of at most 256 colours keeps them exactly; a palette is
/// learned for any other.
///
/// # Errors
///
/// [`EncodeError::DimensionsBeyondFormat`] when either axis exceeds
/// `u16::MAX`, which is the format's own ceiling, and
/// [`EncodeError::Internal`] if the encoder rejects the frame.
fn encode_gif(raster: &Raster) -> Result<Vec<u8>, EncodeError> {
    let (width, height) = sides_in_u16(raster, Format::Gif)?;
    let samples = raster.data();
    let frame = match raster.layout() {
        // A sample is its own index in the palette of every gray.
        Layout::Gray8 => {
            let grays: Vec<u8> = (0..=u8::MAX).flat_map(|gray| [gray; 3]).collect();
            gif::Frame::from_palette_pixels(width, height, samples, grays, None)
        }
        Layout::Rgb8 => {
            let (pixels, _) = samples.as_chunks();
            let (indices, palette) = exact_palette(pixels).map_or_else(|| quantized(pixels), Ok)?;
            gif::Frame::from_palette_pixels(width, height, indices, palette, None)
        }
    };
    let mut out = Vec::new();
    {
        let mut encoder = gif::Encoder::new(&mut out, width, height, &[])
            .map_err(|err| EncodeError::Internal(err.to_string()))?;
        encoder
            .write_frame(&frame)
            .map_err(|err| EncodeError::Internal(err.to_string()))?;
    }
    Ok(out)
}

/// Each of `pixels` as an index into the palette of their own colours, and
/// that palette, in the order the picture first shows them. `None` at the
/// first colour that has no index left: a palette holds 256.
fn exact_palette(pixels: &[[u8; 3]]) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut palette = Vec::new();
    let mut places = HashMap::new();
    let indices = pixels
        .iter()
        .map(|pixel| match places.entry(pixel) {
            Entry::Occupied(place) => Some(*place.get()),
            Entry::Vacant(place) => {
                let index = palette.len().to_u8()?;
                palette.push(*pixel);
                Some(*place.insert(index))
            }
        })
        .collect::<Option<_>>()?;
    Some((indices, palette.into_flattened()))
}

/// Each of `pixels` as an index into a palette learned from a sample of
/// them, and that palette.
///
/// # Errors
///
/// [`EncodeError::Internal`] if the quantizer names a colour past the
/// palette's end.
fn quantized(pixels: &[[u8; 3]]) -> Result<(Vec<u8>, Vec<u8>), EncodeError> {
    let network = NeuQuant::new(1, PALETTE_COLOURS, &palette_sample(pixels));
    // A picture repeats its colours, and a search of the palette is slow: the
    // answer for each of the 2^24 colours, once it has been looked for.
    let mut found = vec![None; 1 << 24_u32];
    let indices = pixels
        .iter()
        .map(|&[red, green, blue]| {
            let known = found.get_mut(u32::from_le_bytes([red, green, blue, 0]).to_usize()?)?;
            if known.is_none() {
                *known = network.index_of(&[red, green, blue, u8::MAX]).to_u8();
            }
            *known
        })
        .collect::<Option<_>>()
        .ok_or_else(|| {
            EncodeError::Internal("the quantizer named a colour past the palette".to_owned())
        })?;
    Ok((indices, network.color_map_rgb()))
}

/// The pixels a palette is learned from, as RGBA: every one where there are
/// at most [`PALETTE_SAMPLE`], and otherwise that many of them, spread evenly.
///
/// The spread is the golden ratio's sequence. The quantizer learns from the
/// sample in an order of its own, in strides of some 500 pixels, and a sample
/// in rows can line up with those: it then learns one part of the picture
/// after another, and forgets the first.
fn palette_sample(pixels: &[[u8; 3]]) -> Vec<u8> {
    let opaque = |&[red, green, blue]: &[u8; 3]| [red, green, blue, u8::MAX];
    if pixels.len() <= PALETTE_SAMPLE {
        return pixels.iter().flat_map(opaque).collect();
    }
    // Each point is a place in the picture, as a fraction of 2^32.
    iter::successors(Some(0_u32), |point| Some(point.wrapping_add(GOLDEN_STEP)))
        .take(PALETTE_SAMPLE)
        .filter_map(|point| {
            let place = u64::from(point).checked_mul(pixels.len().to_u64()?)? >> 32_u32;
            pixels.get(place.to_usize()?)
        })
        .flat_map(opaque)
        .collect()
}

/// Encode as a lossless WebP.
///
/// This is the single documented asterisk in the compliance table: valid
/// `image/webp`, in more bytes than a lossy one. The lossy encoder of
/// `image-webp` 0.2.5 writes wrong pictures and reports no error, so lossy
/// `WebP` waits for a release that corrects it (iiif-server#626).
///
/// # Errors
///
/// [`EncodeError::Internal`] if the encoder rejects the picture.
fn encode_webp(picture: &Picture) -> Result<Vec<u8>, EncodeError> {
    let mut out = Vec::new();
    let encoder = image_webp::WebPEncoder::new(io::Cursor::new(&mut out));
    let (width, height, samples, color) = match picture {
        Picture::Opaque(raster) => (
            raster.width(),
            raster.height(),
            raster.data(),
            match raster.layout() {
                Layout::Gray8 => image_webp::ColorType::L8,
                Layout::Rgb8 => image_webp::ColorType::Rgb8,
            },
        ),
        Picture::Alpha(raster) => (
            raster.width(),
            raster.height(),
            raster.data(),
            match raster.layout() {
                Layout::Gray8 => image_webp::ColorType::La8,
                Layout::Rgb8 => image_webp::ColorType::Rgba8,
            },
        ),
    };
    encoder
        .encode(samples, width, height, color)
        .map_err(|err| EncodeError::Internal(err.to_string()))?;
    Ok(out)
}

/// The side of a JPEG 2000 tile. As one tile, a large picture takes more
/// memory than the encoder lets itself use.
const JP2_TILE_SIDE: u32 = 1024;

/// Encode as a JP2 file wrapping a tiled, reversible 5/3 lossless
/// codestream.
///
/// # Errors
///
/// [`EncodeError::Internal`] if the codestream writer fails.
fn encode_jp2(raster: &Raster) -> Result<Vec<u8>, EncodeError> {
    // Reversible 5/3 lossless codestream, wrapped as a JP2 file.
    let components = match raster.layout() {
        Layout::Gray8 => 1_u16,
        Layout::Rgb8 => 3_u16,
    };
    let samples = j2k::J2kLosslessSamples {
        data: raster.data(),
        width: raster.width(),
        height: raster.height(),
        components,
        bit_depth: 8,
        signed: false,
    };
    let mut options = j2k::J2kLosslessEncodeOptions::default();
    options.tile_size = Some((JP2_TILE_SIDE, JP2_TILE_SIDE));
    // The encoder would decode its whole output again to check it: the tests
    // do that instead, with this decoder and with OpenJPEG.
    options.validation = j2k::J2kEncodeValidation::External;
    let encoded = j2k::encode_j2k_lossless(samples, &options)
        .map_err(|err| EncodeError::Internal(err.to_string()))?;
    let wrapped = j2k::wrap_j2k_codestream(&encoded.codestream, j2k::J2kFileWrapOptions::jp2())
        .map_err(|err| EncodeError::Internal(err.to_string()))?;
    Ok(wrapped)
}

/// Encode as a single-page PDF wrapping a JPEG of the raster.
///
/// The page is exactly the image, at 72 dpi, so one pixel is one point.
/// Hand-rolled by design: ~150 lines beat a dependency.
///
/// # Errors
///
/// Whatever [`encode_jpeg`] returns, since the embedded image is produced
/// by it.
#[expect(
    clippy::too_many_lines,
    reason = "a minimal PDF writer is one linear object list; splitting scatters the xref math"
)]
fn encode_pdf(raster: &Raster, quality: JpegQuality) -> Result<Vec<u8>, EncodeError> {
    let jpeg = encode_jpeg(raster, quality)?;
    let (width, height) = (raster.width(), raster.height());
    let colorspace = match raster.layout() {
        Layout::Gray8 => "/DeviceGray",
        Layout::Rgb8 => "/DeviceRGB",
    };
    let content = format!(
        "q
{width} 0 0 {height} 0 0 cm
/Im0 Do
Q
"
    );

    let mut pdf: Vec<u8> = Vec::with_capacity(jpeg.len().saturating_add(1024));
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let objects: [(usize, Vec<u8>); 5] = [
        (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
        (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
        (
            3,
            format!(
                concat!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] ",
                    "/Resources << /XObject << /Im0 4 0 R >> >> /Contents 5 0 R >>"
                ),
                width = width,
                height = height
            )
            .into_bytes(),
        ),
        (4, {
            let mut object = format!(
                concat!(
                    "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} ",
                    "/ColorSpace {colorspace} /BitsPerComponent 8 /Filter /DCTDecode ",
                    "/Length {len} >>\nstream\n"
                ),
                width = width,
                height = height,
                colorspace = colorspace,
                len = jpeg.len()
            )
            .into_bytes();
            object.extend_from_slice(&jpeg);
            object.extend_from_slice(
                b"
endstream",
            );
            object
        }),
        (
            5,
            format!(
                "<< /Length {} >>
stream
{content}endstream",
                content.len()
            )
            .into_bytes(),
        ),
    ];
    let mut offsets = Vec::with_capacity(objects.len());
    for (number, body) in &objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(
            format!(
                "{number} 0 obj
"
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(
            b"
endobj
",
        );
    }
    let xref_offset = pdf.len();
    pdf.extend_from_slice(
        b"xref
0 6
0000000000 65535 f
",
    );
    for offset in &offsets {
        pdf.extend_from_slice(
            format!(
                "{offset:010} 00000 n
"
            )
            .as_bytes(),
        );
    }
    pdf.extend_from_slice(
        format!(
            "trailer
<< /Size 6 /Root 1 0 R >>
startxref
{xref_offset}
%%EOF
"
        )
        .as_bytes(),
    );
    Ok(pdf)
}

/// Encode as a baseline JPEG.
///
/// # Errors
///
/// [`EncodeError::DimensionsBeyondFormat`] when either axis exceeds
/// `u16::MAX`, which is the format's own ceiling, and
/// [`EncodeError::Internal`] if the encoder rejects the raster.
fn encode_jpeg(raster: &Raster, quality: JpegQuality) -> Result<Vec<u8>, EncodeError> {
    let (width, height) = sides_in_u16(raster, Format::Jpg)?;
    let mut out = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut out, quality.0);
    let samples = match raster.layout() {
        Layout::Gray8 => jpeg_encoder::ColorType::Luma,
        Layout::Rgb8 => jpeg_encoder::ColorType::Rgb,
    };
    encoder
        .encode(raster.data(), width, height, samples)
        .map_err(|err| EncodeError::Internal(err.to_string()))?;
    Ok(out)
}

/// Encode as a PNG, preserving alpha.
///
/// Compressed fast: a response is made once and then cached, and the
/// default setting takes many times as long to make it a little smaller.
///
/// # Errors
///
/// [`EncodeError::Internal`] if the encoder rejects the header or the
/// image data.
fn encode_png(picture: &Picture) -> Result<Vec<u8>, EncodeError> {
    let (width, height, samples, color) = match picture {
        Picture::Opaque(raster) => (
            raster.width(),
            raster.height(),
            raster.data(),
            match raster.layout() {
                Layout::Gray8 => png::ColorType::Grayscale,
                Layout::Rgb8 => png::ColorType::Rgb,
            },
        ),
        Picture::Alpha(raster) => (
            raster.width(),
            raster.height(),
            raster.data(),
            match raster.layout() {
                Layout::Gray8 => png::ColorType::GrayscaleAlpha,
                Layout::Rgb8 => png::ColorType::Rgba,
            },
        ),
    };
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        // Every master is converted to sRGB as it is decoded.
        encoder.set_source_srgb(png::SrgbRenderingIntent::RelativeColorimetric);
        let mut writer = encoder
            .write_header()
            .map_err(|err| EncodeError::Internal(err.to_string()))?;
        writer
            .write_image_data(samples)
            .map_err(|err| EncodeError::Internal(err.to_string()))?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quality_is_printed_as_it_is_read() {
        assert_eq!(JpegQuality(7).to_string(), "7");
        assert_eq!("100".parse().map(|JpegQuality(number)| number), Ok(100));
    }
}
