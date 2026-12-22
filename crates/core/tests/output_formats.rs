// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The complete output-format table: every spec format encodes, and the
//! decodable ones round-trip with correct pixels against the committed
//! deterministic fixture.

#![expect(
    clippy::absolute_paths,
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::decimal_literal_representation,
    clippy::default_numeric_fallback,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::integer_division,
    clippy::integer_division_remainder_used,
    clippy::min_ident_chars,
    clippy::missing_panics_doc,
    clippy::panic,
    clippy::shadow_unrelated,
    clippy::std_instead_of_core,
    clippy::unwrap_used,
    reason = "integration-test code. A panic IS the failure signal, so \
              `# Panics` sections and assertion messages would describe the \
              mechanism a test works by; fixtures are indexed and scaled \
              with arithmetic whose operands are constants in the file above \
              it. The crate under test is held to all of \
              these — this is the harness that proves it."
)]

use std::{fs::File, io::Cursor, path::PathBuf};

use iiif_core::{
    codec::open_master,
    encode::encode,
    eval::evaluate,
    grammar::{Format, ImageRequest},
    image::{Layout, Raster},
    info::Limits,
    pipeline,
};

const LIMITS: Limits = Limits::new(8192, 8192, 67_108_864);

fn serve(path: &str) -> Vec<u8> {
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/rgb_pyramid.tif");
    let mut master = open_master(File::open(fixture).unwrap()).unwrap();
    let request = ImageRequest::parse(path).unwrap();
    let plan = evaluate(&request, 1024, 768, LIMITS).unwrap();
    pipeline::execute(master.as_mut(), &plan).unwrap()
}

/// The fixture pattern: r = x % 256, g = y % 256, b = block marker.
fn expected_pixel(x: u32, y: u32) -> [u8; 3] {
    let channel = |v: u32| u8::try_from(v % 256).expect("mod 256 fits u8");
    [
        channel(x),
        channel(y),
        channel((x / 256) * 64 + (y / 256) * 32),
    ]
}

const REGION: &str = "300,200,256,256/max/0/default";

#[test]
fn tif_output_roundtrips_exactly() {
    let bytes = serve(&format!("{REGION}.tif"));
    let mut decoder = tiff::decoder::Decoder::new(Cursor::new(&bytes)).unwrap();
    let (width, height) = decoder.dimensions().unwrap();
    assert_eq!((width, height), (256, 256));
    let tiff::decoder::DecodingResult::U8(data) = decoder.read_image().unwrap() else {
        panic!("expected 8-bit output");
    };
    let off = ((100 * 256 + 100) * 3) as usize;
    assert_eq!(&data[off..off + 3], &expected_pixel(400, 300));
}

#[test]
fn webp_output_is_lossless() {
    let bytes = serve(&format!("{REGION}.webp"));
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WEBP");
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(&bytes)).unwrap();
    assert_eq!(decoder.dimensions(), (256, 256));
    let mut data = vec![0_u8; decoder.output_buffer_size().unwrap()];
    decoder.read_image(&mut data).unwrap();
    let off = ((100 * 256 + 100) * 3) as usize;
    // Lossless: exact.
    assert_eq!(&data[off..off + 3], &expected_pixel(400, 300));
}

#[test]
fn jp2_output_decodes_exactly() {
    let bytes = serve(&format!("{REGION}.jp2"));
    let mut decoder = j2k::J2kDecoder::new(&bytes).unwrap();
    assert_eq!(decoder.info().dimensions, (256, 256));
    let mut out = vec![0_u8; 256 * 256 * 3];
    decoder
        .decode_into(&mut out, 256 * 3, j2k::PixelFormat::Rgb8)
        .unwrap();
    let off = ((100 * 256 + 100) * 3) as usize;
    // Reversible 5/3: exact.
    assert_eq!(&out[off..off + 3], &expected_pixel(400, 300));
}

#[test]
fn gif_output_decodes_with_palette_tolerance() {
    let bytes = serve(&format!("{REGION}.gif"));
    assert_eq!(&bytes[..6], b"GIF89a");
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = options.read_info(Cursor::new(&bytes)).unwrap();
    let frame = decoder.read_next_frame().unwrap().unwrap();
    assert_eq!((frame.width, frame.height), (256, 256));
    let off = ((100 * 256 + 100) * 4) as usize;
    let expected = expected_pixel(400, 300);
    for (channel, want) in expected.iter().enumerate() {
        let got = frame.buffer[off + channel];
        assert!(
            got.abs_diff(*want) <= 24,
            "palette channel {channel}: got {got}, expected ≈{want}"
        );
    }
}

#[test]
fn pdf_output_embeds_the_jpeg() {
    let bytes = serve(&format!("{REGION}.pdf"));
    assert!(bytes.starts_with(b"%PDF-1.4"));
    assert!(bytes.ends_with(b"%%EOF\n"));
    let body = String::from_utf8_lossy(&bytes);
    assert!(body.contains("/Filter /DCTDecode"));
    assert!(body.contains("/MediaBox [0 0 256 256]"));
    // The DCTDecode stream is a real JPEG (SOI marker present).
    let soi = bytes.windows(2).position(|width| width == [0xFF, 0xD8]);
    assert!(soi.is_some(), "no JPEG SOI in PDF");
}

#[test]
fn alpha_survives_webp_and_flattens_elsewhere() {
    // 45° rotation produces alpha; webp keeps it, gif/tif/pdf flatten.
    let bytes = serve("300,200,256,256/max/45/default.webp");
    let decoder = image_webp::WebPDecoder::new(Cursor::new(&bytes)).unwrap();
    assert!(decoder.has_alpha(), "webp should keep rotation alpha");
    let bytes = serve("300,200,256,256/max/45/default.tif");
    let mut decoder = tiff::decoder::Decoder::new(Cursor::new(&bytes)).unwrap();
    assert_eq!(
        decoder.colortype().unwrap(),
        tiff::ColorType::RGB(8),
        "tif flattens to opaque RGB"
    );
}

/// Encode to TIFF, an opaque format, and decode every sample back.
fn through_tiff(raster: &Raster) -> (tiff::ColorType, Vec<u8>) {
    let bytes = encode(raster, Format::Tif).unwrap();
    let mut decoder = tiff::decoder::Decoder::new(Cursor::new(&bytes)).unwrap();
    let tiff::decoder::DecodingResult::U8(data) = decoder.read_image().unwrap() else {
        panic!("expected 8-bit output");
    };
    (decoder.colortype().unwrap(), data)
}

#[test]
fn an_opaque_raster_reaches_an_opaque_format_unchanged() {
    let gray = Raster::new(2, 1, Layout::Gray8, vec![9, 200]);
    assert_eq!(
        through_tiff(&gray),
        (tiff::ColorType::Gray(8), vec![9, 200])
    );
    let rgb = Raster::new(2, 1, Layout::Rgb8, vec![1, 2, 3, 4, 5, 6]);
    assert_eq!(
        through_tiff(&rgb),
        (tiff::ColorType::RGB(8), vec![1, 2, 3, 4, 5, 6])
    );
}

#[test]
fn an_alpha_raster_reaches_an_opaque_format_over_white() {
    // Alpha 51 is a fifth: 100 becomes 20 + 204, 0 becomes 204.
    let gray = Raster::new(2, 1, Layout::GrayA8, vec![100, 51, 9, 255]);
    assert_eq!(
        through_tiff(&gray),
        (tiff::ColorType::Gray(8), vec![224, 9])
    );
    let rgb = Raster::new(2, 1, Layout::Rgba8, vec![0, 100, 255, 51, 7, 8, 9, 0]);
    assert_eq!(
        through_tiff(&rgb),
        (tiff::ColorType::RGB(8), vec![204, 224, 255, 255, 255, 255])
    );
}
