// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The complete output-format table: every spec format encodes, and the
//! decodable ones round-trip with correct pixels against the committed
//! deterministic fixture.

#[path = "support/pattern.rs"]
pub mod pattern;
#[path = "support/png_image.rs"]
pub mod png_image;
#[path = "support/serving.rs"]
pub mod serving;

use core::error::Error;
use std::io;

use color_quant::NeuQuant;
use gif::{ColorOutput, DecodeOptions};
use iiif_core::{
    encode::{EncodeError, JpegQuality, encode},
    grammar::Format,
    image::{AlphaRaster, Layout, Picture, Raster},
};
use image_webp::WebPDecoder;
use j2k::{J2kDecoder, PixelFormat};
use tiff::{ColorType, TiffResult, decoder::Decoder};
use zune_jpeg::JpegDecoder;

use crate::{
    pattern::{assert_every_pixel, expected_pixel, pixel_at},
    png_image::decode_png,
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

/// A decoded WebP; its samples are RGB where it has no alpha.
struct WebP {
    size: (u32, u32),
    samples: Vec<u8>,
}

/// Decode a WebP.
///
/// # Errors
///
/// The bytes are not a WebP the decoder accepts.
fn decode_webp(encoded: &[u8]) -> Result<WebP, Box<dyn Error>> {
    let mut decoder = WebPDecoder::new(io::Cursor::new(encoded))?;
    let size = decoder.output_buffer_size().ok_or("too large for memory")?;
    let mut samples = vec![0; size];
    decoder.read_image(&mut samples)?;
    Ok(WebP {
        size: decoder.dimensions(),
        samples,
    })
}

/// A decoded GIF: the palette of its one frame, and each pixel's index in it.
struct Gif {
    size: (u16, u16),
    palette: Vec<[u8; 3]>,
    indices: Vec<u8>,
}

impl Gif {
    /// The colour of every pixel; `None` where an index is past the palette.
    fn samples(&self) -> Option<Vec<u8>> {
        let pixels: Option<Vec<_>> = self
            .indices
            .iter()
            .map(|index| self.palette.get(usize::from(*index)).copied())
            .collect();
        Some(pixels?.into_flattened())
    }
}

/// Decode a GIF's first frame.
///
/// # Errors
///
/// The bytes are not a GIF the decoder accepts, or it has no frame with a
/// palette of its own.
fn decode_gif(encoded: &[u8]) -> Result<Gif, Box<dyn Error>> {
    let mut decoder = DecodeOptions::new().read_info(io::Cursor::new(encoded))?;
    let frame = decoder.read_next_frame()?.ok_or("no frame")?;
    let (palette, partial) = frame.palette.as_deref().ok_or("no palette")?.as_chunks();
    if !partial.is_empty() {
        return Err("a palette entry is cut short".into());
    }
    Ok(Gif {
        size: (frame.width, frame.height),
        palette: palette.to_vec(),
        indices: frame.buffer.to_vec(),
    })
}

/// The samples of `raster` once it is a GIF and is decoded again.
///
/// # Errors
///
/// It does not encode, or what it encodes to does not decode.
fn through_gif(raster: Raster) -> Result<Vec<u8>, Box<dyn Error>> {
    let encoded = encode(&Picture::Opaque(raster), Format::Gif, JpegQuality::DEFAULT)?;
    Ok(decode_gif(&encoded)?
        .samples()
        .ok_or("an index is past the palette")?)
}

/// The answer to the region and size `asked` of the fixture `name`, as every
/// encoder is given it.
///
/// # Errors
///
/// It is not served, or the answer is not a TIFF.
fn raster(name: &str, asked: &str) -> Result<Raster, Box<dyn Error>> {
    let image = decode_tiff(&serve(name, &format!("{asked}/0/default.tif"))?)?;
    let (width, height) = image.size;
    Ok(Raster::new(width, height, Layout::Rgb8, image.samples)?)
}

/// The differences of every sample of two pictures of one size, added up.
fn error(ours: &[u8], theirs: &[u8]) -> u64 {
    assert_eq!(ours.len(), theirs.len(), "sample count mismatch");
    ours.iter()
        .zip(theirs)
        .map(|(sample, other)| u64::from(sample.abs_diff(*other)))
        .sum()
}

/// The samples of `raster` in the 256 colours that the quantizer learns from
/// every pixel of it.
fn learned_from_every_pixel(raster: &Raster) -> Vec<u8> {
    let (pixels, _) = raster.data().as_chunks();
    let mut mapped: Vec<_> = pixels
        .iter()
        .map(|&[red, green, blue]| [red, green, blue, u8::MAX])
        .collect();
    let network = NeuQuant::new(1, 256, mapped.as_flattened());
    for pixel in &mut mapped {
        network.map_pixel(pixel);
    }
    mapped
        .into_iter()
        .flat_map(|[red, green, blue, _]| [red, green, blue])
        .collect()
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
    let image = decode_webp(&bytes).expect("the answer is a WebP");
    assert_eq!(image.size, (256, 256));
    // Lossless: exact.
    assert_every_pixel(&image.samples, (256, 256), (300, 200));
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
fn a_gif_of_a_gray_picture_is_exact() {
    let grays: Vec<u8> = (0..=u8::MAX).rev().collect();
    let raster = Raster::new(32, 8, Layout::Gray8, grays.clone()).expect("the raster is whole");
    let samples = through_gif(raster).expect("the raster round-trips");
    let expected: Vec<u8> = grays.iter().flat_map(|gray| [*gray; 3]).collect();
    assert_eq!(samples, expected);
}

#[test]
fn a_gif_of_as_many_colours_as_a_palette_holds_is_exact() {
    let colours: Vec<u8> = (0..=u8::MAX)
        .flat_map(|step| [step, step.wrapping_mul(7), step.wrapping_mul(31)])
        .collect();
    let raster = Raster::new(64, 4, Layout::Rgb8, colours.clone()).expect("the raster is whole");
    let samples = through_gif(raster).expect("the raster round-trips");
    assert_eq!(samples, colours);
}

#[test]
fn a_gif_of_one_colour_more_than_a_palette_holds_learns_its_palette() {
    let colours: Vec<u8> = (0..=u8::MAX)
        .flat_map(|step| [step, step.wrapping_mul(7), step.wrapping_mul(31)])
        .chain([0, 0, 1])
        .collect();
    let picture = Raster::new(257, 1, Layout::Rgb8, colours).expect("the raster is whole");
    let expected = learned_from_every_pixel(&picture);
    let encoded = encode(&Picture::Opaque(picture), Format::Gif, JpegQuality::DEFAULT)
        .expect("the raster encodes");
    let gif = decode_gif(&encoded).expect("the answer is a GIF");
    assert!(gif.palette.len() <= 256, "{} entries", gif.palette.len());
    assert_eq!(gif.samples(), Some(expected));
}

#[test]
fn a_gif_lists_its_colours_in_the_order_the_picture_first_shows_them() {
    let [red, blue, green] = [[255, 0, 0], [0, 0, 255], [0, 255, 0]];
    let pixels = [red, blue, red, green, blue, red].concat();
    let raster = Raster::new(3, 2, Layout::Rgb8, pixels).expect("the raster is whole");
    let encoded = encode(&Picture::Opaque(raster), Format::Gif, JpegQuality::DEFAULT)
        .expect("the raster encodes");
    let gif = decode_gif(&encoded).expect("the answer is a GIF");
    assert_eq!(gif.palette.get(..3), Some([red, blue, green].as_slice()));
    assert_eq!(gif.indices, [0, 1, 0, 2, 1, 0]);
}

#[test]
fn a_gif_no_larger_than_the_sample_learns_from_every_pixel() {
    // The sample is 512 by 512.
    for region in ["0,0,300,300", "0,0,512,512"] {
        let picture = raster(MASTER, &format!("{region}/max")).expect("the region is served");
        let expected = learned_from_every_pixel(&picture);
        let samples = through_gif(picture).expect("the raster round-trips");
        assert!(samples == expected, "{region}: another palette was learned");
    }
}

#[test]
fn a_gif_of_a_larger_picture_is_closer_to_it_than_one_learned_from_every_pixel() {
    // Of every n-th pixel, this picture gives a palette further from it than
    // one learned from every pixel: the order of the sample matters.
    let picture =
        raster("iiif_validator_reference.tif", "full/^2000,").expect("the picture is served");
    let whole = learned_from_every_pixel(&picture);
    let encoded = encode(
        &Picture::Opaque(picture.clone()),
        Format::Gif,
        JpegQuality::DEFAULT,
    )
    .expect("the raster encodes");
    let gif = decode_gif(&encoded).expect("the answer is a GIF");
    assert_eq!(gif.size, (2000, 2000));
    assert!(gif.palette.len() <= 256, "{} entries", gif.palette.len());
    let sampled = gif.samples().expect("every index is within the palette");
    let (made, allowed) = (
        error(&sampled, picture.data()),
        error(&whole, picture.data()),
    );
    assert!(made < allowed, "{made} against {allowed}");
}

#[test]
fn the_largest_lossless_outputs_hold_the_pixels_of_the_png() {
    // What `^max` is under the server's default limits, for either master.
    let largest = |master, format| serve(master, &format!("full/^6688,5016/0/default.{format}"));
    for (master, color) in [
        (MASTER, ColorType::RGB(8)),
        ("layout_gray16.tif", ColorType::Gray(8)),
    ] {
        let png = largest(master, "png").expect("a PNG is served");
        let (info, pixels) = decode_png(io::Cursor::new(png)).expect("the answer is a PNG");
        assert_eq!((info.width, info.height), (6688, 5016), "{master}");

        let served = largest(master, "tif").expect("a TIFF is served");
        let tiff = decode_tiff(&served).expect("the answer is a TIFF");
        assert_eq!((tiff.size, tiff.color), ((6688, 5016), color), "{master}");
        assert!(tiff.samples == pixels, "{master}: the TIFF differs");

        let encoded = largest(master, "webp").expect("a WebP is served");
        let webp = decode_webp(&encoded).expect("the answer is a WebP");
        assert_eq!(webp.size, (6688, 5016), "{master}");
        // A WebP has no gray: each of its channels holds the gray sample.
        let is_gray = color == ColorType::Gray(8);
        let rgb = if is_gray {
            pixels.iter().flat_map(|gray| [*gray; 3]).collect()
        } else {
            pixels
        };
        assert!(webp.samples == rgb, "{master}: the WebP differs");

        if is_gray {
            let answer = largest(master, "gif").expect("a GIF is served");
            let gif = decode_gif(&answer).expect("the answer is a GIF");
            assert_eq!(gif.size, (6688, 5016), "{master}");
            let samples = gif.samples().expect("every index is within the palette");
            assert!(samples == rgb, "{master}: the GIF differs");
        }
    }
}

#[test]
fn a_jpeg_answer_is_the_same_bytes_on_every_platform() {
    // An answer has one strong `ETag`, whatever machine made it, so its bytes
    // may not depend on the processor. The pattern's edges fall inside a
    // block, and neither side is whole blocks.
    let rgb: &[u8] = include_bytes!("../../../tests/fixtures/jpeg_answer_rgb.jpg");
    let gray: &[u8] = include_bytes!("../../../tests/fixtures/jpeg_answer_gray.jpg");
    for (quality, recorded) in [("default", rgb), ("gray", gray)] {
        let answer = serve(MASTER, &format!("203,205,123,117/max/0/{quality}.jpg"))
            .expect("the region is served");
        assert!(answer == recorded, "{quality}: the answer is other bytes");
    }
}

#[test]
fn a_lower_quality_is_a_smaller_jpeg() {
    let picture =
        Picture::Opaque(raster(MASTER, "203,205,123,117/max").expect("the region is served"));
    let lower = JpegQuality::new(60).expect("the encoder has it");
    let of_today: &[u8] = include_bytes!("../../../tests/fixtures/jpeg_answer_rgb.jpg");
    let [at_60, at_85] = [lower, JpegQuality::DEFAULT]
        .map(|quality| encode(&picture, Format::Jpg, quality).expect("the raster encodes"));
    assert!(at_85 == of_today, "the default is other bytes");
    assert!(
        at_60.len() < at_85.len(),
        "{} bytes against {}",
        at_60.len(),
        at_85.len()
    );
    // A PDF holds the JPEG of the same quality.
    let pdf = encode(&picture, Format::Pdf, lower).expect("the raster encodes");
    assert!(
        pdf.windows(at_60.len()).any(|held| held == at_60),
        "the PDF holds another JPEG"
    );
}

#[test]
fn a_jpeg_quality_is_a_whole_number_from_1_to_100() {
    for (text, number) in [("1", 1), ("100", 100)] {
        let parsed = text.parse::<JpegQuality>();
        assert_eq!(parsed.ok(), JpegQuality::new(number), "{text}");
        assert!(parsed.is_ok(), "{text}");
    }
    for text in ["0", "101", "256", "-1", "8.5", "high", ""] {
        assert_eq!(
            text.parse::<JpegQuality>(),
            Err("not a whole number from 1 to 100"),
            "{text}"
        );
    }
}

#[test]
fn a_quality_applies_to_the_formats_that_hold_a_jpeg() {
    let quality = JpegQuality::DEFAULT;
    for (format, applied) in [
        (Format::Jpg, Some(quality)),
        (Format::Pdf, Some(quality)),
        (Format::Png, None),
        (Format::Tif, None),
        (Format::Gif, None),
        (Format::Webp, None),
        (Format::Jp2, None),
    ] {
        assert_eq!(quality.applied_to(format), applied, "{format}");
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
    Ok(decode_tiff(&encode(
        picture,
        Format::Tif,
        JpegQuality::DEFAULT,
    )?)?)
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

    let jp2 = encode(&gray, Format::Jp2, JpegQuality::DEFAULT).expect("the raster encodes");
    let mut jp2_decoder = J2kDecoder::new(&jp2).expect("the answer is a JP2");
    assert_eq!(jp2_decoder.info().components, 1);
    let mut samples = vec![0; 2];
    jp2_decoder
        .decode_into(&mut samples, 2, PixelFormat::Gray8)
        .expect("the image decodes");
    assert_eq!(samples, [9, 200]);

    let gif = encode(&gray, Format::Gif, JpegQuality::DEFAULT).expect("the raster encodes");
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

    let jpeg = encode(&gray, Format::Jpg, JpegQuality::DEFAULT).expect("the raster encodes");
    let mut jpeg_decoder = JpegDecoder::new(io::Cursor::new(&jpeg));
    jpeg_decoder.decode_headers().expect("the answer is a JPEG");
    assert_eq!(jpeg_decoder.info().map(|info| info.components), Some(1));

    let pdf = encode(&gray, Format::Pdf, JpegQuality::DEFAULT).expect("the raster encodes");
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
                encode(&raster, format, JpegQuality::DEFAULT).map_err(|err| err.to_string()),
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
        assert!(
            encode(&widest, format, JpegQuality::DEFAULT).is_ok(),
            "{format:?}"
        );
    }
}

#[test]
fn an_encoder_failure_carries_what_the_encoder_said() {
    assert_eq!(
        EncodeError::Internal("disk full".to_owned()).to_string(),
        "encoder failure: disk full"
    );
}

#[test]
fn a_png_says_that_it_is_srgb() {
    let encoded = serve(MASTER, &format!("{REGION}.png")).expect("the request is served");
    let reader = png::Decoder::new(io::Cursor::new(encoded))
        .read_info()
        .expect("it is a PNG");
    assert_eq!(
        reader.info().srgb,
        Some(png::SrgbRenderingIntent::RelativeColorimetric)
    );
}
