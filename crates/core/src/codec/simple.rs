// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Plain JPEG and PNG masters: decoded whole (they have no pyramid or tiles to
//! exploit), served by cropping the resident raster.
//!
//! `check` advises converting large ones to pyramids; small images are fine
//! here.

use std::io;

use super::{CodecError, Ladder, Master, guard_resident_pixels, outside_the_matrix};
use zune_jpeg::{
    JpegDecoder,
    errors::DecodeErrors,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

use crate::{
    eval::CropRect,
    image::{AlphaRaster, CopyRect, Layout, Raster, pixel_count},
    info::ImageDescription,
};

/// A fully decoded single-resolution master.
#[derive(Debug)]
#[expect(
    clippy::module_name_repetitions,
    reason = "`jp2::Master` and `simple::Master` would SHADOW `codec::Master`, \
          the trait they implement, in any scope importing both. The \
          prefix is what keeps the implementation distinguishable from \
          the interface."
)]
pub struct SimpleMaster {
    /// The whole image, decoded once at open time — these formats carry
    /// no pyramid to decode a region from.
    raster: Raster,
}

impl SimpleMaster {
    /// Decode a plain JPEG master (incl. CMYK/YCCK via zune-jpeg's
    /// conversion to RGB).
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the stream does not decode;
    /// [`CodecError::Unsupported`] for a kind of JPEG that is not read;
    /// [`CodecError::LimitExceeded`] when it declares too many pixels.
    #[inline]
    pub fn from_jpeg(bytes: &[u8]) -> Result<Self, CodecError> {
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
        // Headers first: dimensions must clear the bomb ceiling before
        // any pixel buffer is allocated.
        decoder
            .decode_headers()
            .map_err(|err| jpeg_refusal(&err, "headers"))?;
        let (declared_width, declared_height) = jpeg_dimensions(&decoder)?;
        guard_resident_pixels(declared_width, declared_height)?;
        let pixels = decoder
            .decode()
            .map_err(|err| jpeg_refusal(&err, "decode"))?;
        // Read again: a header may leave the height to a marker after the
        // first scan (DNL, ITU-T T.81 B.2.5).
        let (width, height) = jpeg_dimensions(&decoder)?;
        Ok(Self {
            raster: Raster::new(width, height, Layout::Rgb8, pixels)?,
        })
    }

    /// Decode a PNG master of any colour type and depth: a palette is
    /// applied, a 16-bit sample is its high byte, and alpha is composited
    /// over white.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when the stream does not decode;
    /// [`CodecError::LimitExceeded`] when it declares too many pixels.
    #[inline]
    pub fn from_png(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut decoder = png::Decoder::new(io::Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder
            .read_info()
            .map_err(|err| CodecError::Corrupt(format!("PNG decode: {err}")))?;
        // Header dimensions are known here. Guard before the frame buffer is
        // allocated.
        {
            let info = reader.info();
            guard_resident_pixels(info.width, info.height)?;
        }
        let mut buf = vec![
            0_u8;
            reader
                .output_buffer_size()
                .ok_or_else(|| CodecError::Corrupt("PNG size overflow".to_owned()))?
        ];
        let info = reader
            .next_frame(&mut buf)
            .map_err(|err| CodecError::Corrupt(format!("PNG decode: {err}")))?;
        buf.truncate(info.buffer_size());
        let (width, height) = (info.width, info.height);
        // IIIF output formats are opaque (jpg) or would just carry the
        // flattening anyway.
        let over_white = |layout, samples| {
            AlphaRaster::new(width, height, layout, samples)
                .map(|picture| picture.flatten_over_white())
        };
        let raster = match info.color_type {
            png::ColorType::Grayscale => Raster::new(width, height, Layout::Gray8, buf),
            png::ColorType::Rgb => Raster::new(width, height, Layout::Rgb8, buf),
            png::ColorType::GrayscaleAlpha => over_white(Layout::Gray8, buf),
            png::ColorType::Rgba => over_white(Layout::Rgb8, buf),
            png::ColorType::Indexed => {
                return Err(CodecError::Corrupt("PNG palette not applied".to_owned()));
            }
        }?;
        Ok(Self { raster })
    }
}

/// Why the decoder does not read a JPEG, at this `step`: it is of a kind
/// that is not read, or it is malformed.
fn jpeg_refusal(err: &DecodeErrors, step: &str) -> CodecError {
    if let DecodeErrors::Unsupported(_) = err {
        outside_the_matrix(format_args!("a JPEG that is not read: {err}"))
    } else {
        CodecError::Corrupt(format!("JPEG {step}: {err}"))
    }
}

/// The width and height a JPEG decoder has read so far.
///
/// # Errors
///
/// [`CodecError::Corrupt`] when it has read no frame header.
fn jpeg_dimensions(decoder: &JpegDecoder<ZCursor<&[u8]>>) -> Result<(u32, u32), CodecError> {
    decoder
        .info()
        .map(|info| (u32::from(info.width), u32::from(info.height)))
        .ok_or_else(|| CodecError::Corrupt("JPEG has no dimensions".to_owned()))
}

impl Master for SimpleMaster {
    /// No-op: these formats decode whole at open time and run no
    /// internal thread pool.
    #[inline]
    fn set_internal_parallelism(&mut self, _allow: bool) {}

    #[inline]
    fn dimensions(&self) -> (u32, u32) {
        (self.raster.width(), self.raster.height())
    }

    #[inline]
    fn describe(&self) -> ImageDescription {
        // No pyramid, no tiles: sizes lists the one complete size. Honest
        // structure — viewers fall back to whole-image requests.
        Ladder::new(self.raster.width(), self.raster.height(), []).describe(None)
    }

    #[inline]
    fn advisories(&self) -> Vec<String> {
        if pixel_count(self.raster.width(), self.raster.height()) > 4_000_000 {
            vec![format!(
                "untiled {}×{} master decodes whole on every request; convert to a \
                pyramidal format for fast deep zoom: vips tiffsave in out.tif --tile \
                --pyramid --compression jpeg",
                self.raster.width(),
                self.raster.height()
            )]
        } else {
            Vec::new()
        }
    }

    #[inline]
    fn decode_crop(&mut self, crop: CropRect, _output: (u32, u32)) -> Result<Raster, CodecError> {
        let mut out = self.raster.zeroed_like(crop.width, crop.height)?;
        out.blit(
            &self.raster,
            CopyRect {
                src_x: crop.x,
                src_y: crop.y,
                width: crop.width,
                height: crop.height,
            },
            0,
            0,
        )?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
