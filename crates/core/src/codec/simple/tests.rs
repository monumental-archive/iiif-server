// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What opening a master that is decoded whole reads, the advice it carries,
//! and the refusals of one that is not read.

use super::*;
use crate::{
    codec::tests::{copied, remedied, remedy_of, whole},
    encode::encode,
    grammar::Format,
    image::Picture,
};

/// The master `bytes` open to: a plain JPEG or a PNG.
type Open = fn(Vec<u8>) -> Result<SimpleMaster, CodecError>;

#[test]
fn a_large_master_is_advised_to_become_a_pyramid() {
    // Two large images, of two colours each.
    let samples = [[200, 200, 200], [60, 60, 60]].map(|pixel| pixel.repeat(2_001_000));
    let raster = Raster::new(2001, 2000, Layout::Rgb8, samples.concat()).expect("it is whole");
    let picture = Picture::Opaque(raster);
    let kinds: [(Format, Open, &str); 2] = [
        (Format::Png, SimpleMaster::from_png, "in.png"),
        (Format::Jpg, SimpleMaster::from_jpeg, "in.jpg"),
    ];
    for (format, open, input) in kinds {
        let bytes = encode(&picture, format).expect("the raster encodes");
        let mut master = open(bytes.clone()).expect("the master opens");
        let [advice] = <[Advice; 1]>::try_from(master.advisories()).expect("one piece of advice");
        assert_eq!(
            advice.to_string(),
            format!(
                "untiled 2001\u{d7}2000 master decodes whole on every request \u{2014} convert \
                with: vips tiffsave \"{input}[fail_on=warning]\" out.tif --tile --pyramid --compression deflate"
            )
        );
        let mut copy = remedied(&bytes, &advice.remedy);
        assert!(
            whole(copy.as_mut()) == whole(&mut master),
            "a pixel of the copy of {input} is another"
        );
    }
}

#[test]
fn a_master_of_four_million_pixels_is_not_large() {
    for (width, advised) in [(4_000_000, 0), (4_000_001, 1)] {
        let master = SimpleMaster::opened(width, 1, Encoded::Png(Vec::new()))
            .expect("the size is under the ceiling");
        assert_eq!(master.advisories().len(), advised, "{width}\u{d7}1");
    }
}

#[test]
fn a_master_past_the_ceiling_is_made_a_pyramid_by_its_command() {
    // One bit to a pixel, all of them black.
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 20_000, 14_000);
    encoder.set_depth(png::BitDepth::One);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&vec![0; 2500 * 14_000]))
        .expect("the image encodes");
    let err = SimpleMaster::from_png(bytes.clone()).expect_err("it is past the ceiling");
    let copy = remedied(&bytes, &remedy_of(err));
    assert_eq!(copy.dimensions(), (20_000, 14_000));
}

/// A sound JPEG of a kind that is not read: lossless, each colour in a scan
/// of its own.
const LOSSLESS: &[u8] = include_bytes!("../../../../../tests/fixtures/layout_lossless_planes.jpg");

/// The size of the master that `bytes` open to as a JPEG.
///
/// # Errors
///
/// The words they are refused with.
fn opened(bytes: &[u8]) -> Result<(u32, u32), String> {
    SimpleMaster::from_jpeg(bytes.to_vec())
        .map(|master| master.dimensions())
        .map_err(|err| err.to_string())
}

/// A JPEG that ends where its image data would start: a Huffman table, then
/// the segments `frame` and `scan`.
fn header(frame: &[u8], scan: &[u8]) -> Vec<u8> {
    let table = b"\xFF\xC4\0\x15\0\x01\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x01";
    [b"\xFF\xD8", table.as_slice(), frame, scan].concat()
}

/// The one scan of a gray JPEG that is not lossless.
const GRAY_SCAN: &[u8] = b"\xFF\xDA\0\x08\x01\x01\0\0\x3F\0";

#[test]
fn what_the_decoder_will_not_decode_is_refused_when_opened() {
    let planes = "a JPEG that is not read: Unsupported lossless Huffman JPEG configuration: only \
        8-bit grayscale or full-resolution interleaved YCbCr/RGB is supported";
    let twelve_bit = header(b"\xFF\xC1\0\x0B\x0C\0\x10\0\x10\x01\x01\x11\0", GRAY_SCAN);
    for (jpeg, refusal) in [
        (LOSSLESS, outside_the_matrix(planes, JPEG_INPUT).to_string()),
        (
            &twelve_bit,
            outside_the_matrix("a JPEG of 12-bit samples", JPEG_INPUT).to_string(),
        ),
    ] {
        assert_eq!(opened(jpeg), Err(refusal));
    }
}

#[test]
fn a_jpeg_with_no_height_in_its_header_is_refused() {
    // Baseline, which the decoder reads, and progressive, which it does not.
    for (kind, scan) in [(0xC0, GRAY_SCAN), (0xC2, b"\xFF\xDA\0\x08\x01\x01\0\0\0\0")] {
        let frame = [0xFF, kind, 0, 0x0B, 8, 0, 0, 0, 0x10, 1, 1, 0x11, 0];
        assert_eq!(
            opened(&header(&frame, scan)),
            Err(
                "unsupported master: a JPEG whose height is not in its header but after its \
                image data (DNL) \u{2014} export it again from its source"
                    .to_owned()
            ),
            "{kind:#X}"
        );
    }
}

#[test]
fn a_malformed_jpeg_is_corrupt() {
    assert_eq!(
        opened(b"\xFF\xD8\xFF\xD9"),
        Err("corrupt master: JPEG headers: \"Premature End of image\"".to_owned())
    );
}

/// A 512×384 PNG whose image data is cut off.
const CUT_PNG: &[u8] = include_bytes!("../../../../../tests/fixtures/cut_rgb.png");

/// A 16×16 lossless JPEG that ends where its image data would start.
const CUT_JPEG: &[u8] = include_bytes!("../../../../../tests/fixtures/cut_lossless_gray.jpg");

/// A 512×384 PNG.
const PNG: &[u8] = include_bytes!("../../../../../tests/fixtures/rgb_plain.png");

/// A 1024×768 baseline JPEG.
const JPEG: &[u8] = include_bytes!("../../../../../tests/fixtures/rgb_plain.jpg");

/// A 512×384 progressive JPEG.
const PROGRESSIVE: &[u8] = include_bytes!("../../../../../tests/fixtures/rgb_progressive.jpg");

/// The refusal of a JPEG whose image data ends early.
const CUT_SHORT: &str = "corrupt master: the JPEG's image data ends before the file says it does, \
    so the file may be cut short, or lack only its end, which can be written without loss \
    \u{2014} copy it again from its source; only if you have looked at the picture and it is \
    whole, then convert with: { cat in.jpg; printf '\\377\\331'; } > out.jpg";

/// The whole image of an opened master.
///
/// # Errors
///
/// The words its decoding is refused with.
fn decoded(mut master: SimpleMaster) -> Result<Raster, String> {
    let (width, height) = master.dimensions();
    let whole = CropRect {
        x: 0,
        y: 0,
        width,
        height,
    };
    master
        .decode_crop(whole, (width, height))
        .map_err(|err| err.to_string())
}

/// The master of a JPEG whose header is whole.
fn jpeg(bytes: &[u8]) -> SimpleMaster {
    SimpleMaster::from_jpeg(bytes.to_vec()).expect("the header is whole")
}

#[test]
fn a_jpeg_cut_short_is_an_error_and_never_a_picture() {
    assert_eq!((JPEG.len(), PROGRESSIVE.len()), (97_465, 7_788));
    for (whole, kept) in [
        (JPEG, 24_366),
        (JPEG, 48_732),
        (JPEG, 73_098),
        (PROGRESSIVE, 3_894),
    ] {
        let cut = whole.get(..kept).expect("the fixture is longer");
        assert_eq!(
            decoded(jpeg(cut)),
            Err(CUT_SHORT.to_owned()),
            "{kept} bytes"
        );
    }
}

#[test]
fn a_jpeg_without_its_end_marker_is_refused_like_a_cut_one() {
    for file in [JPEG, PROGRESSIVE] {
        let endless = file.strip_suffix(b"\xFF\xD9").expect("an end marker");
        assert_eq!(decoded(jpeg(endless)), Err(CUT_SHORT.to_owned()));
    }
}

#[test]
fn a_jpeg_without_its_end_is_made_whole_by_its_command() {
    for file in [JPEG, PROGRESSIVE] {
        let endless = file.strip_suffix(b"\xFF\xD9").expect("an end marker");
        let err = jpeg(endless)
            .encoded
            .decode(1, 1)
            .expect_err("the image data has no end");
        let copy = copied(endless, &remedy_of(err));
        assert!(copy == file, "the copy is another file");
    }
}

#[test]
fn stray_bytes_between_header_segments_are_read_past() {
    for file in [JPEG, PROGRESSIVE] {
        let whole = decoded(jpeg(file)).expect("the fixture is whole");
        // The first segment follows the start marker.
        let segments = file.strip_prefix(b"\xFF\xD8").expect("a start marker");
        let comment = b"\xFF\xD8\xFF\xFE\0\x02\0\0\0";
        let stray = [comment.as_slice(), segments].concat();
        assert_eq!(decoded(jpeg(&stray)), Ok(whole));
    }
}

#[test]
fn a_jpeg_with_damaged_image_data_is_corrupt() {
    // A frame marker in the middle of the image data.
    let mut damaged = JPEG.to_vec();
    damaged
        .get_mut(48_732..)
        .and_then(|rest| rest.first_chunk_mut())
        .map(|bytes| *bytes = *b"\xFF\xC0")
        .expect("the fixture is longer");
    assert_eq!(
        decoded(jpeg(&damaged)),
        Err("corrupt master: JPEG decode: \"Premature marker in JPEG scan\"".to_owned())
    );
}

#[test]
fn a_png_cut_short_is_an_error() {
    assert_eq!(PNG.len(), 422_154);
    // The last four bytes are the checksum of the end chunk, which holds no
    // image data: a file that lacks only those is whole.
    for kept in [105_538, 211_077, 316_615, 422_149] {
        let cut = PNG.get(..kept).expect("the fixture is longer").to_vec();
        let master = SimpleMaster::from_png(cut).expect("the header is whole");
        assert_eq!(
            decoded(master),
            Err("corrupt master: PNG decode: unexpected end of file".to_owned()),
            "{kept} bytes"
        );
    }
}

#[test]
fn opening_reads_the_header_and_no_pixel() {
    for (opened, (width, height), refusal) in [
        (
            SimpleMaster::from_png(CUT_PNG.to_vec()),
            (512, 384),
            "corrupt master: PNG decode: unexpected end of file",
        ),
        (
            SimpleMaster::from_jpeg(CUT_JPEG.to_vec()),
            (16, 16),
            CUT_SHORT,
        ),
    ] {
        let master = opened.expect("the header is whole");
        assert_eq!(master.dimensions(), (width, height));
        assert_eq!(master.describe(), Ladder::new(width, height).describe(None));
        assert_eq!(decoded(master), Err(refusal.to_owned()));
    }
}

#[test]
fn every_crop_is_cut_from_one_decode() {
    let mut master = SimpleMaster::from_png(PNG.to_vec()).expect("the master opens");
    let corner = CropRect {
        x: 0,
        y: 0,
        width: 2,
        height: 2,
    };
    let first = master
        .decode_crop(corner, (2, 2))
        .expect("the crop decodes");
    // With the file gone, only the pixels already decoded can answer.
    master.encoded = Encoded::Png(Vec::new());
    let again = master
        .decode_crop(corner, (2, 2))
        .expect("the image is decoded already");
    assert_eq!(again, first);
}

#[test]
fn a_jpeg_of_two_components_is_refused_when_opened() {
    let jpeg = header(
        b"\xFF\xC0\0\x0E\x08\0\x10\0\x10\x02\x01\x11\0\x02\x11\0",
        b"\xFF\xDA\0\x0A\x02\x01\0\x02\0\0\x3F\0",
    );
    let what = "a JPEG of 2 components";
    assert_eq!(
        opened(&jpeg),
        Err(outside_the_matrix(what, JPEG_INPUT).to_string())
    );
}

#[test]
fn an_indexed_png_without_its_palette_is_refused_when_opened() {
    let indexed = include_bytes!("../../../../../tests/fixtures/layout_palette.png");
    let start = indexed
        .windows(4)
        .position(|name| name == b"PLTE")
        .expect("the fixture has a palette");
    // An ancillary chunk of a name no decoder knows is skipped.
    let mut bytes = indexed.to_vec();
    bytes
        .get_mut(start..)
        .and_then(|chunk| chunk.first_chunk_mut())
        .map(|name| *name = *b"plTe")
        .expect("the name is four bytes");
    let err = SimpleMaster::from_png(bytes).expect_err("there is no palette");
    assert_eq!(
        err.to_string(),
        "corrupt master: PNG headers: an indexed image has no palette"
    );
}
