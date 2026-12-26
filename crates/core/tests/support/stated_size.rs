// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The size an answer states in the header of its own format.

use core::error::Error;
use std::io;

use gif::DecodeOptions;
use iiif_core::grammar::Format;
use image_webp::WebPDecoder;
use j2k::J2kDecoder;
use tiff::decoder::Decoder as TiffDecoder;
use zune_jpeg::JpegDecoder;

/// The width and height `answer` states, in pixels. A PDF states its page,
/// which is one point to a pixel.
///
/// # Errors
///
/// The bytes are not a file of `format`, or state no size.
pub(crate) fn stated_size(format: Format, answer: &[u8]) -> Result<(u32, u32), Box<dyn Error>> {
    let file = io::Cursor::new(answer);
    match format {
        Format::Jpg => {
            let mut decoder = JpegDecoder::new(file);
            decoder.decode_headers()?;
            let (width, height) = decoder.dimensions().ok_or("a JPEG states its size")?;
            Ok((width.try_into()?, height.try_into()?))
        }
        Format::Tif => Ok(TiffDecoder::new(file)?.dimensions()?),
        Format::Png => Ok(png::Decoder::new(file).read_info()?.info().size()),
        Format::Gif => {
            let decoder = DecodeOptions::new().read_info(file)?;
            Ok((decoder.width().into(), decoder.height().into()))
        }
        Format::Jp2 => Ok(J2kDecoder::new(answer)?.info().dimensions),
        Format::Pdf => {
            let text = String::from_utf8_lossy(answer);
            let (_, after) = text
                .split_once("/MediaBox [0 0 ")
                .ok_or("a PDF states its page")?;
            let (page, _) = after.split_once(']').ok_or("a page box ends")?;
            let (width, height) = page.split_once(' ').ok_or("a page has two sides")?;
            Ok((width.parse()?, height.parse()?))
        }
        Format::Webp => Ok(WebPDecoder::new(file)?.dimensions()),
        _ => Err(format!("no reader for {format}").into()),
    }
}
