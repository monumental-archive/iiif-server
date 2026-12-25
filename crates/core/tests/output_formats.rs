// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The complete output-format table: every spec format encodes, and the
//! decodable ones round-trip with correct pixels against the committed
//! deterministic fixture.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

#[path = "support/pattern.rs"]
pub mod pattern;
#[path = "support/serving.rs"]
pub mod serving;

use core::error::Error;
use std::io;

use gif::{ColorOutput, DecodeOptions};
use iiif_core::{
    encode::{EncodeError, encode},
    grammar::Format,
    image::{AlphaRaster, Layout, Picture, Raster},
};
use image_webp::WebPDecoder;
use j2k::{J2kDecoder, PixelFormat};
use tiff::{ColorType, TiffResult, decoder::Decoder};
use zune_jpeg::JpegDecoder;

use crate::{
    pattern::{assert_every_pixel, expected_pixel, pixel_at},
    serving::serve,
};

const MASTER: &str = "rgb_pyramid.tif";

const REGION: &str = "300,200,256,256/max/0/default";

/// A decoded TIFF.
#[derive(Debug, PartialEq)]
struct Tiff {
    color: ColorType,
    size: (u32, u32),
    samples: Vec<u8>,
}

/// Decode a TIFF's first image.
///
/// # Errors
///
/// The bytes are not a TIFF the decoder accepts.
fn decode_tiff(encoded: &[u8]) -> TiffResult<Tiff> {
    let mut decoder = Decoder::new(io::Cursor::new(encoded))?;
    let mut samples = vec![0; decoder.image_buffer_layout()?.complete_len];
    decoder.read_image_bytes(&mut samples)?;
    Ok(Tiff {
        color: decoder.colortype()?,
        size: decoder.dimensions()?,
        samples,
    })
}

#[test]
fn tif_output_roundtrips_exactly() {
    let bytes = serve(MASTER, &format!("{REGION}.tif")).expect("the region is served");
    let image = decode_tiff(&bytes).expect("the answer is a TIFF");
    assert_eq!(image.size, (256, 256));
    assert_eq!(image.color, ColorType::RGB(8), "8-bit output");
    assert_every_pixel(&image.samples, (256, 256), (300, 200));
}

#[test]
fn webp_output_is_lossless() {
    let bytes = serve(MASTER, &format!("{REGION}.webp")).expect("the region is served");
    assert_eq!(bytes.get(..4), Some(b"RIFF".as_slice()));
    assert_eq!(bytes.get(8..12), Some(b"WEBP".as_slice()));
    let mut decoder = WebPDecoder::new(io::Cursor::new(&bytes)).expect("the answer is a WebP");
    assert_eq!(decoder.dimensions(), (256, 256));
    let size = decoder.output_buffer_size().expect("the image fits memory");
    let mut samples = vec![0; size];
    decoder.read_image(&mut samples).expect("the image decodes");
    // Lossless: exact.
    assert_every_pixel(&samples, (256, 256), (300, 200));
}

#[test]
fn jp2_output_decodes_exactly() {
    let bytes = serve(MASTER, &format!("{REGION}.jp2")).expect("the region is served");
    let mut decoder = J2kDecoder::new(&bytes).expect("the answer is a JP2");
    assert_eq!(decoder.info().dimensions, (256, 256));
    let mut samples = vec![0; 256 * 256 * 3];
    decoder
        .decode_into(&mut samples, 256 * 3, PixelFormat::Rgb8)
        .expect("the image decodes");
    // Reversible 5/3: exact.
    assert_every_pixel(&samples, (256, 256), (300, 200));
}

#[test]
fn gif_output_decodes_with_palette_tolerance() {
    let bytes = serve(MASTER, &format!("{REGION}.gif")).expect("the region is served");
    assert!(bytes.starts_with(b"GIF89a"));
    let mut options = DecodeOptions::new();
    options.set_color_output(ColorOutput::RGBA);
    let mut decoder = options
        .read_info(io::Cursor::new(&bytes))
        .expect("the answer is a GIF");
    let frame = decoder
        .read_next_frame()
        .expect("the frame decodes")
        .expect("the GIF has a frame");
    assert_eq!((frame.width, frame.height), (256, 256));
    let rgba: [u8; 4] = pixel_at(&frame.buffer, 256, 100, 100).expect("inside the image");
    for (channel, (got, wanted)) in rgba.iter().zip(expected_pixel(400, 300)).enumerate() {
        assert!(
            got.abs_diff(wanted) <= 24,
            "palette channel {channel}: got {got}, expected ≈{wanted}"
        );
    }
}

#[test]
fn pdf_output_embeds_the_jpeg() {
    let bytes = serve(MASTER, &format!("{REGION}.pdf")).expect("the region is served");
    assert!(bytes.starts_with(b"%PDF-1.4"));
    assert!(bytes.ends_with(b"%%EOF\n"));
    let body = String::from_utf8_lossy(&bytes);
    assert!(body.contains("/Filter /DCTDecode"));
    assert!(body.contains("/MediaBox [0 0 256 256]"));
    // The DCTDecode stream is a real JPEG (SOI marker present).
    let soi = bytes.windows(2).position(|pair| pair == [0xFF, 0xD8]);
    assert!(soi.is_some(), "no JPEG SOI in PDF");
}

#[test]
fn alpha_survives_webp_and_flattens_elsewhere() {
    // 45° rotation produces alpha; webp keeps it, gif/tif/pdf flatten.
    let webp =
        serve(MASTER, "300,200,256,256/max/45/default.webp").expect("the rotation is served");
    let decoder = WebPDecoder::new(io::Cursor::new(&webp)).expect("the answer is a WebP");
    assert!(decoder.has_alpha(), "webp should keep rotation alpha");
    let tif = serve(MASTER, "300,200,256,256/max/45/default.tif").expect("the rotation is served");
    assert_eq!(
        decode_tiff(&tif).expect("the answer is a TIFF").color,
        ColorType::RGB(8),
        "tif flattens to opaque RGB"
    );
}

/// Encode to TIFF, an opaque format, and decode every sample back.
///
/// # Errors
///
/// The raster does not encode, or what it encodes to is not a TIFF.
fn through_tiff(picture: &Picture) -> Result<Tiff, Box<dyn Error>> {
    Ok(decode_tiff(&encode(picture, Format::Tif)?)?)
}

#[test]
fn an_opaque_raster_reaches_an_opaque_format_unchanged() {
    let gray = Picture::Opaque(
        Raster::new(2, 1, Layout::Gray8, vec![9, 200]).expect("the raster is whole"),
    );
    assert_eq!(
        through_tiff(&gray).expect("the raster round-trips"),
        Tiff {
            color: ColorType::Gray(8),
            size: (2, 1),
            samples: vec![9, 200]
        }
    );
    let rgb = Picture::Opaque(
        Raster::new(2, 1, Layout::Rgb8, vec![1, 2, 3, 4, 5, 6]).expect("the raster is whole"),
    );
    assert_eq!(
        through_tiff(&rgb).expect("the raster round-trips"),
        Tiff {
            color: ColorType::RGB(8),
            size: (2, 1),
            samples: vec![1, 2, 3, 4, 5, 6]
        }
    );
}

#[test]
fn an_alpha_raster_reaches_an_opaque_format_over_white() {
    // Alpha 51 is a fifth: 100 becomes 20 + 204, 0 becomes 204.
    let gray = Picture::Alpha(
        AlphaRaster::new(2, 1, Layout::Gray8, vec![100, 51, 9, 255]).expect("the raster is whole"),
    );
    assert_eq!(
        through_tiff(&gray).expect("the raster round-trips"),
        Tiff {
            color: ColorType::Gray(8),
            size: (2, 1),
            samples: vec![224, 9]
        }
    );
    let rgb = Picture::Alpha(
        AlphaRaster::new(2, 1, Layout::Rgb8, vec![0, 100, 255, 51, 7, 8, 9, 0])
            .expect("the raster is whole"),
    );
    assert_eq!(
        through_tiff(&rgb).expect("the raster round-trips"),
        Tiff {
            color: ColorType::RGB(8),
            size: (2, 1),
            samples: vec![204, 224, 255, 255, 255, 255]
        }
    );
}

#[test]
fn a_gray_raster_stays_gray_in_every_opaque_format() {
    let gray = Picture::Opaque(
        Raster::new(2, 1, Layout::Gray8, vec![9, 200]).expect("the raster is whole"),
    );

    let jp2 = encode(&gray, Format::Jp2).expect("the raster encodes");
    let mut jp2_decoder = J2kDecoder::new(&jp2).expect("the answer is a JP2");
    assert_eq!(jp2_decoder.info().components, 1);
    let mut samples = vec![0; 2];
    jp2_decoder
        .decode_into(&mut samples, 2, PixelFormat::Gray8)
        .expect("the image decodes");
    assert_eq!(samples, [9, 200]);

    let gif = encode(&gray, Format::Gif).expect("the raster encodes");
    let mut options = DecodeOptions::new();
    options.set_color_output(ColorOutput::RGBA);
    let mut gif_decoder = options
        .read_info(io::Cursor::new(&gif))
        .expect("the answer is a GIF");
    let frame = gif_decoder
        .read_next_frame()
        .expect("the frame decodes")
        .expect("the GIF has a frame");
    // Two colours fit a palette: exact.
    assert_eq!(*frame.buffer, [9, 9, 9, 255, 200, 200, 200, 255]);

    let jpeg = encode(&gray, Format::Jpg).expect("the raster encodes");
    let mut jpeg_decoder = JpegDecoder::new(io::Cursor::new(&jpeg));
    jpeg_decoder.decode_headers().expect("the answer is a JPEG");
    assert_eq!(jpeg_decoder.info().map(|info| info.components), Some(1));

    let pdf = encode(&gray, Format::Pdf).expect("the raster encodes");
    assert!(String::from_utf8_lossy(&pdf).contains("/ColorSpace /DeviceGray"));
}

#[test]
fn a_side_past_sixteen_bits_is_refused_by_the_formats_that_store_it_in_them() {
    for (width, height) in [(0x0001_0000, 1), (1, 0x0001_0000)] {
        let raster = Picture::Opaque(
            Raster::new(width, height, Layout::Gray8, vec![0; 0x0001_0000])
                .expect("the raster is whole"),
        );
        for (format, name) in [
            (Format::Jpg, "jpg"),
            (Format::Gif, "gif"),
            // Its image is a JPEG.
            (Format::Pdf, "jpg"),
        ] {
            assert_eq!(
                encode(&raster, format).map_err(|err| err.to_string()),
                Err(format!(
                    "{width}×{height} exceeds what {name} can represent"
                )),
                "{format:?}"
            );
        }
    }
    let widest = Picture::Opaque(
        Raster::new(0xFFFF, 1, Layout::Gray8, vec![0; 0xFFFF]).expect("the raster is whole"),
    );
    for format in [Format::Jpg, Format::Gif, Format::Pdf] {
        assert!(encode(&widest, format).is_ok(), "{format:?}");
    }
}

#[test]
fn an_encoder_failure_carries_what_the_encoder_said() {
    assert_eq!(
        EncodeError::Internal("disk full".to_owned()).to_string(),
        "encoder failure: disk full"
    );
}
