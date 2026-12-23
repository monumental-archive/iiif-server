// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Output encoders: the complete spec table.
//!
//! `jpg`/`png` are the level-2 core; `tif`, `gif`, `jp2` (lossless), `pdf`
//! (hand-rolled single-image wrapper), and `webp` (lossless — the one
//! documented asterisk: valid `image/webp`, larger files, because lossy webp
//! would require C libwebp) complete it.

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

extern crate alloc;

use alloc::borrow::Cow;
use core::{error::Error, fmt};
use std::io;

use crate::{
    grammar::Format,
    image::{Layout, Raster},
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

#[expect(
    clippy::missing_trait_methods,
    reason = "unsatisfiable on stable, measured with rustc rather than argued: \
              `provide` is E0658 `error_generic_member_access`, and \
              `type_id` is E0658 `error_type_id` — \"this is memory-unsafe \
              to override in user code\". `source` is implemented where \
              this type has one; `description` and `cause` are deprecated \
              and are left to the standard library's own implementations."
)]
impl Error for EncodeError {}

/// JPEG quality used for all lossy output. Fixed: capability is baked in,
/// not toggled, and derivative caching lives at the CDN — a stable byte
/// stream per URL matters more than a knob.
const JPEG_QUALITY: u8 = 85;

/// Encode a raster in the requested format.
///
/// # Errors
///
/// See [`EncodeError`]; every format succeeds for any raster within the
/// format's own representational limits.
#[inline]
#[expect(
    clippy::module_name_repetitions,
    reason = "`encode::encode(raster, format)` is how this reads at the \
          call site, and the module is the noun while the function is \
          the verb. Renaming the verb to avoid the noun would make both \
          worse."
)]
pub fn encode(raster: &Raster, format: Format) -> Result<Vec<u8>, EncodeError> {
    match format {
        Format::Jpg => encode_jpeg(raster),
        Format::Png => encode_png(raster),
        Format::Tif => encode_tiff(raster),
        Format::Gif => encode_gif(raster),
        Format::Webp => encode_webp(raster),
        Format::Jp2 => encode_jp2(raster),
        Format::Pdf => encode_pdf(raster),
    }
}

/// What the samples of an opaque raster are: a [`Layout`] without the ones
/// that carry alpha, so that an opaque format's encoder has no case for
/// them.
#[derive(Clone, Copy)]
enum OpaqueColor {
    /// Single channel.
    Gray,
    /// Three channels, RGB order.
    Rgb,
}

/// The raster with any alpha composited over white, for the formats that
/// are opaque, and what its samples are. One that is already opaque is
/// lent, not copied.
fn opaque(raster: &Raster) -> (Cow<'_, Raster>, OpaqueColor) {
    let layout = raster.layout();
    let flattened = if layout.has_alpha() {
        Cow::Owned(raster.clone().flatten_over_white())
    } else {
        Cow::Borrowed(raster)
    };
    let color = match layout {
        Layout::Gray8 | Layout::GrayA8 => OpaqueColor::Gray,
        Layout::Rgb8 | Layout::Rgba8 => OpaqueColor::Rgb,
    };
    (flattened, color)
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
/// Alpha is flattened over white first: this writer emits opaque colour
/// types only.
///
/// # Errors
///
/// [`EncodeError::Internal`] if the TIFF writer rejects the buffer or the
/// dimensions, which for an in-memory cursor means a raster whose length
/// disagrees with its declared size.
fn encode_tiff(raster: &Raster) -> Result<Vec<u8>, EncodeError> {
    use tiff::encoder::{TiffEncoder, colortype};
    // Keep TIFF output opaque: alpha flattens over white.
    let (flattened, color) = opaque(raster);
    let mut cursor = io::Cursor::new(Vec::new());
    {
        let mut encoder =
            TiffEncoder::new(&mut cursor).map_err(|err| EncodeError::Internal(err.to_string()))?;
        let (width, height, data) = (flattened.width(), flattened.height(), flattened.data());
        match color {
            OpaqueColor::Gray => encoder.write_image::<colortype::Gray8>(width, height, data),
            OpaqueColor::Rgb => encoder.write_image::<colortype::RGB8>(width, height, data),
        }
        .map_err(|err| EncodeError::Internal(err.to_string()))?;
    }
    Ok(cursor.into_inner())
}

/// Encode as a palettized GIF.
///
/// Alpha is flattened over white; the encoder quantizes, switching to
/// `NeuQuant` beyond 256 distinct colours.
///
/// # Errors
///
/// [`EncodeError::DimensionsBeyondFormat`] when either axis exceeds
/// `u16::MAX`, which is the format's own ceiling, and
/// [`EncodeError::Internal`] if the encoder rejects the frame.
fn encode_gif(raster: &Raster) -> Result<Vec<u8>, EncodeError> {
    // GIF is palettized and opaque here: flatten, then let the encoder
    // quantize (it switches to NeuQuant beyond 256 distinct colors).
    let (flattened, color) = opaque(raster);
    let (width, height) = sides_in_u16(&flattened, Format::Gif)?;
    let rgb;
    let pixels = match color {
        OpaqueColor::Rgb => flattened.data(),
        OpaqueColor::Gray => {
            rgb = flattened
                .data()
                .iter()
                .flat_map(|&px| [px, px, px])
                .collect::<Vec<u8>>();
            rgb.as_slice()
        }
    };
    let frame = gif::Frame::from_rgb(width, height, pixels);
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

/// Encode as a lossless WebP.
///
/// Lossless only — the single documented asterisk in the compliance
/// table, because lossy WebP would require C libwebp and this crate
/// parses and produces no C.
///
/// # Errors
///
/// [`EncodeError::Internal`] if the encoder rejects the raster.
fn encode_webp(raster: &Raster) -> Result<Vec<u8>, EncodeError> {
    // Lossless only — the single documented asterisk in the compliance
    // table (lossy webp would require C libwebp).
    let mut out = Vec::new();
    let encoder = image_webp::WebPEncoder::new(io::Cursor::new(&mut out));
    let color = match raster.layout() {
        Layout::Gray8 => image_webp::ColorType::L8,
        Layout::GrayA8 => image_webp::ColorType::La8,
        Layout::Rgb8 => image_webp::ColorType::Rgb8,
        Layout::Rgba8 => image_webp::ColorType::Rgba8,
    };
    encoder
        .encode(raster.data(), raster.width(), raster.height(), color)
        .map_err(|err| EncodeError::Internal(err.to_string()))?;
    Ok(out)
}

/// Encode as a JP2 file wrapping a reversible 5/3 lossless codestream.
///
/// Alpha is flattened over white; only gray and RGB reach the codestream.
///
/// # Errors
///
/// [`EncodeError::Internal`] if the codestream writer fails.
fn encode_jp2(raster: &Raster) -> Result<Vec<u8>, EncodeError> {
    // Reversible 5/3 lossless codestream, wrapped as a JP2 file.
    let (flattened, color) = opaque(raster);
    let components = match color {
        OpaqueColor::Gray => 1_u16,
        OpaqueColor::Rgb => 3_u16,
    };
    let samples = j2k::J2kLosslessSamples {
        data: flattened.data(),
        width: flattened.width(),
        height: flattened.height(),
        components,
        bit_depth: 8,
        signed: false,
    };
    let options = j2k::J2kLosslessEncodeOptions::default();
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
fn encode_pdf(raster: &Raster) -> Result<Vec<u8>, EncodeError> {
    let (flattened, color) = opaque(raster);
    let jpeg = encode_jpeg(&flattened)?;
    let (width, height) = (flattened.width(), flattened.height());
    let colorspace = match color {
        OpaqueColor::Gray => "/DeviceGray",
        OpaqueColor::Rgb => "/DeviceRGB",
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
/// JPEG is opaque, so a raster carrying alpha is flattened over white
/// first; opaque rasters are encoded without the copy.
///
/// # Errors
///
/// [`EncodeError::DimensionsBeyondFormat`] when either axis exceeds
/// `u16::MAX`, which is the format's own ceiling, and
/// [`EncodeError::Internal`] if the encoder rejects the raster.
fn encode_jpeg(raster: &Raster) -> Result<Vec<u8>, EncodeError> {
    // JPEG is opaque: flatten any alpha over white first.
    let (flattened, color) = opaque(raster);
    let (width, height) = sides_in_u16(&flattened, Format::Jpg)?;
    let mut out = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut out, JPEG_QUALITY);
    let samples = match color {
        OpaqueColor::Gray => jpeg_encoder::ColorType::Luma,
        OpaqueColor::Rgb => jpeg_encoder::ColorType::Rgb,
    };
    encoder
        .encode(flattened.data(), width, height, samples)
        .map_err(|err| EncodeError::Internal(err.to_string()))?;
    Ok(out)
}

/// Encode as a PNG, preserving alpha.
///
/// The only output format here that carries an alpha channel through
/// rather than flattening it.
///
/// # Errors
///
/// [`EncodeError::Internal`] if the encoder rejects the header or the
/// image data.
fn encode_png(raster: &Raster) -> Result<Vec<u8>, EncodeError> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, raster.width(), raster.height());
        encoder.set_color(match raster.layout() {
            Layout::Gray8 => png::ColorType::Grayscale,
            Layout::Rgb8 => png::ColorType::Rgb,
            Layout::GrayA8 => png::ColorType::GrayscaleAlpha,
            Layout::Rgba8 => png::ColorType::Rgba,
        });
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|err| EncodeError::Internal(err.to_string()))?;
        writer
            .write_image_data(raster.data())
            .map_err(|err| EncodeError::Internal(err.to_string()))?;
    }
    Ok(out)
}
