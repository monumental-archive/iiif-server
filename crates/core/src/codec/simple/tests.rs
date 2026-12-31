// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What opening a master that is decoded whole reads, the advice it carries,
//! and the refusals of one that is not read.

use core::iter;
use std::collections::HashSet;

use jpeg_encoder::{
    ColorType as Samples,
    SamplingFactor::{self, F_1_1, F_1_2, F_1_4, F_2_1, F_2_2, F_2_4, F_4_1, F_4_2},
};
use png::{
    ColorType::{Grayscale, GrayscaleAlpha, Indexed, Rgb, Rgba},
    chunk::IDAT,
};
use rstest::rstest;
use tiff::encoder::compression::{CompressionAlgorithm as _, Deflate};

use super::*;
use crate::{
    codec::tests::{
        Held, ODD, advice_of, after_the_words, attempted, flattened_by_vips, nonzero, odd_samples,
        pnm, pnm_of_bytes, read_by_vips, remedied, remedy_of, run, sample_at, saved_as,
        saved_with_alpha, webp, webp_canvas, webp_of_a_part, whole,
    },
    encode::encode,
    grammar::Format,
    image::Picture,
};

/// The master `bytes` open to, one of a kind that is decoded whole.
type Open = fn(Vec<u8>) -> Result<SimpleMaster, CodecError>;

/// The file of a kind that holds an RGB picture of this size and these samples.
type Made = fn((u16, u16), Vec<u8>) -> Vec<u8>;

/// The answer this server gives in a `format` that holds this picture.
fn encoded((width, height): (u16, u16), samples: Vec<u8>, format: Format) -> Vec<u8> {
    let raster = Raster::new(width.into(), height.into(), Layout::Rgb8, samples);
    encode(&Picture::Opaque(raster.expect("it is whole")), format).expect("the raster encodes")
}

#[rstest]
#[case::png(|size, samples| encoded(size, samples, Format::Png), SimpleMaster::from_png, "in.png")]
#[case::jpeg(
    |size, samples| encoded(size, samples, Format::Jpg),
    SimpleMaster::from_jpeg,
    "in.jpg"
)]
#[case::gif(|size, samples| encoded(size, samples, Format::Gif), SimpleMaster::from_gif, "in.gif")]
#[case::webp(
    |size, samples| encoded(size, samples, Format::Webp),
    SimpleMaster::from_webp,
    "in.webp"
)]
#[case::bmp(bmp_of_rgb, SimpleMaster::from_bmp, "in.bmp")]
#[case::pnm(
    |size, samples: Vec<u8>| pnm_of_bytes(size, &samples),
    SimpleMaster::from_pnm,
    "in.ppm"
)]
fn a_large_master_is_advised_to_become_a_pyramid(
    #[case] made: Made,
    #[case] open: Open,
    #[case] input: &str,
) {
    let bytes = made((2001, 2000), samples((2001, 2000), 3));
    let mut master = open(bytes.clone()).expect("the master opens");
    let advice = advice_of(&master);
    assert_eq!(
        advice.what,
        "untiled 2001\u{d7}2000 master decodes whole on every request"
    );
    assert_eq!(
        advice.remedy.told(false),
        format!(
            "convert with: vips tiffsave \"{input}[fail_on=warning]\" out.tif --tile --pyramid \
            --compression deflate"
        )
    );
    let pixels = whole(&mut master);
    remedied(input, &bytes, &advice.remedy, &Held::Whole(&pixels));
}

#[test]
fn a_master_of_four_million_pixels_is_not_large() {
    for (width, advised) in [(4_000_000, 0), (4_000_001, 1)] {
        let remedy = Remedy::made_plain_first(PNG_INPUT);
        let master =
            SimpleMaster::opened((width, 1), Encoded::Png(Vec::new()), Layout::Gray8, remedy)
                .expect("the size is under the ceiling");
        assert_eq!(master.advisories().len(), advised, "{width}\u{d7}1");
    }
}

#[test]
fn a_master_past_the_ceiling_is_made_a_pyramid_by_its_command() {
    // One bit to a pixel. Eight side by side are a byte, the same in eight rows:
    // the second lowest of their column's number times their row's.
    let size = (20_000, 14_000);
    let eight_at = |column: u32, row: u32| {
        let [_, _, byte, _] = column.wrapping_mul(row / 8).to_be_bytes();
        byte
    };
    let data: Vec<u8> = (0..size.1)
        .flat_map(|row| (0..2500).map(move |column| eight_at(column, row)))
        .collect();
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, size.0, size.1);
    encoder.set_depth(png::BitDepth::One);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&data))
        .expect("the image encodes");
    let err = SimpleMaster::from_png(bytes.clone()).expect_err("it is past the ceiling");

    let (right, bottom) = (19_744, 13_744);
    let regions = [
        (0, 0),
        (right, 0),
        (0, bottom),
        (right, bottom),
        (9872, 6872),
    ]
    .map(|(x, y)| {
        let region = CropRect {
            x,
            y,
            width: nonzero(256),
            height: nonzero(256),
        };
        let samples = (y..)
            .take(256)
            .flat_map(|row| (x..).take(256).map(move |column| (column, row)))
            .map(|(column, row)| {
                let is_white = eight_at(column / 8, row) << (column % 8) >= 128;
                if is_white { 255 } else { 0 }
            });
        let pixels = Raster::new(256, 256, Layout::Gray8, samples.collect());
        (region, pixels.expect("it is whole"))
    });
    let unlike: HashSet<_> = regions.iter().map(|(_, pixels)| pixels.data()).collect();
    assert_eq!(unlike.len(), regions.len(), "no two are alike");
    let held = Held::Regions((nonzero(size.0), nonzero(size.1)), &regions);
    remedied("a large PNG", &bytes, &remedy_of(err), &held);
}

/// Width and height of the masters of each kind below. The rows hold every
/// sample with every alpha, and the last column is the first one again, but for
/// the lower byte of its samples of 16 bits.
const SIZE: (u32, u32) = (257, 256);

/// The lowest `count` bits of a `value`, the highest of them first.
fn bits_of(value: i32, count: u32) -> impl Iterator<Item = bool> {
    (0..count)
        .rev()
        .map(move |place| (value >> place) & 1_i32 == 1_i32)
}

/// `bits` as bytes, the first the highest, and the last byte filled up with
/// `filler`.
fn packed(bits: &[bool], filler: bool) -> Vec<u8> {
    bits.chunks(8)
        .map(|eight| {
            let full = eight.iter().copied().chain(iter::repeat(filler)).take(8);
            full.fold(0, |byte, bit| (byte << 1_i32) | u8::from(bit))
        })
        .collect()
}

/// A PNG of a colour type and a depth, plain or interlaced, with a `tRNS` chunk
/// or without.
#[derive(Debug, Clone, Copy)]
struct PngKind {
    /// What the samples of a pixel are.
    color: png::ColorType,
    /// Bits to a sample.
    bits: u8,
    /// Whether some of its colours are transparent by a `tRNS` chunk.
    is_keyed: bool,
    /// Whether its rows are in the seven passes of Adam7.
    is_interlaced: bool,
}

impl PngKind {
    /// The samples of the pixel at `x`, `y`. The last of a kind with alpha is
    /// the row's number.
    fn pixel(self, x: u32, y: u32) -> Vec<u16> {
        let ([row, ..], [_, repeat, ..]) = (y.to_le_bytes(), x.to_le_bytes());
        let channels = u8::try_from(self.color.samples()).expect("there are four at most");
        let has_alpha = matches!(channels, 2 | 4);
        (1..=channels)
            .map(|channel| {
                let sample = if has_alpha && channel == channels {
                    row
                } else {
                    sample_at(x, y, channel)
                };
                if self.bits == 16 {
                    // Colours that differ in their lower byte alone.
                    u16::from_be_bytes([sample, row.wrapping_add(repeat)])
                } else {
                    u16::from(sample & self.most())
                }
            })
            .collect()
    }

    /// What its `tRNS` chunk holds: the alpha of each colour of a palette but
    /// the last, or the colour of the pixel at 0, 5.
    fn transparent(self) -> Vec<u8> {
        if self.color == Indexed {
            let but_the_last = 0..self.most();
            return but_the_last.map(|index| index.wrapping_mul(37)).collect();
        }
        let colour = self.pixel(0, 5);
        colour.into_iter().flat_map(u16::to_be_bytes).collect()
    }

    /// The most that a sample of 8 bits or fewer holds.
    fn most(self) -> u8 {
        u8::MAX >> 8_u8.saturating_sub(self.bits)
    }

    /// The file: [`SIZE`] pixels, and a palette whose colours are all unlike.
    fn file(self) -> Vec<u8> {
        // The first column and row of each pass, and the steps to the next.
        let passes: &[(u32, u32, usize, usize)] = if self.is_interlaced {
            &[
                (0, 0, 8, 8),
                (4, 0, 8, 8),
                (0, 4, 4, 8),
                (2, 0, 4, 4),
                (0, 2, 2, 4),
                (1, 0, 2, 2),
                (0, 1, 1, 2),
            ]
        } else {
            &[(0, 0, 1, 1)]
        };
        let (width, height) = SIZE;
        let mut rows = Vec::new();
        for &(left, top, across, down) in passes {
            for y in (top..height).step_by(down) {
                let bits: Vec<_> = (left..width)
                    .step_by(across)
                    .flat_map(|x| self.pixel(x, y))
                    .flat_map(|sample| bits_of(sample.into(), self.bits.into()))
                    .collect();
                // No filter.
                rows.push(0);
                rows.extend(packed(&bits, false));
            }
        }
        let mut stream = Vec::new();
        Deflate::default()
            .write_to(&mut stream, &rows)
            .expect("the rows compress");

        let mut info = png::Info::with_size(width, height);
        info.color_type = self.color;
        info.bit_depth = png::BitDepth::from_u8(self.bits).expect("there is such a depth");
        info.interlaced = self.is_interlaced;
        info.trns = self.is_keyed.then(|| self.transparent().into());
        info.palette = (self.color == Indexed).then(|| {
            (0..=self.most())
                .flat_map(|index| [index.wrapping_mul(73), !index, index.wrapping_mul(151)])
                .collect()
        });
        let mut file = Vec::new();
        png::Encoder::with_info(&mut file, info)
            .and_then(png::Encoder::write_header)
            .and_then(|mut writer| {
                writer.write_chunk(IDAT, &stream)?;
                writer.finish()
            })
            .expect("the PNG encodes");
        file
    }
}

/// The marker that starts the frame of a JPEG of each coding this server reads
/// (ITU-T T.81, Table B.1).
const BASELINE: u8 = 0xC0;
/// See [`BASELINE`].
const EXTENDED: u8 = 0xC1;
/// See [`BASELINE`].
const BY_STEPS: u8 = 0xC2;
/// See [`BASELINE`].
const WITHOUT_LOSS: u8 = 0xC3;
/// See [`BASELINE`].
const ARITHMETIC_IN_ORDER: u8 = 0xC9;
/// See [`BASELINE`].
const ARITHMETIC_BY_STEPS: u8 = 0xCA;

/// The segment that says that the three components of a JPEG are RGB: Adobe's,
/// its transform 0.
const ADOBE_RGB: &[u8] = b"\xFF\xEE\0\x0EAdobe\0\x64\0\0\0\0\0";

/// The samples of an image of this size, so many `channels` to a pixel.
fn samples((width, height): (u32, u32), channels: u8) -> Vec<u8> {
    (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| (0..channels).map(move |channel| sample_at(x, y, channel)))
        .collect()
}

/// A JPEG of the [`samples`] of so many channels, taken for these, in a
/// `coding` with loss.
fn lossy((channels, taken_for): (u8, Samples), sampling: SamplingFactor, coding: u8) -> Vec<u8> {
    let [width, height] = <[u32; 2]>::from(SIZE).map(|side| side.try_into().expect("it is short"));
    let mut file = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut file, 90);
    encoder.set_sampling_factor(sampling);
    encoder.set_progressive(coding == BY_STEPS);
    encoder
        .encode(&samples(SIZE, channels), width, height, taken_for)
        .expect("the samples encode");
    if coding == EXTENDED {
        // A baseline frame is an extended one that has no use for the more it
        // may have.
        let frame = file
            .array_windows()
            .position(|pair| *pair == [0xFF, BASELINE]);
        let marker = file.iter_mut().skip(frame.expect("a frame")).nth(1);
        *marker.expect("it is two bytes") = EXTENDED;
    }
    file
}

/// `jpeg`, whose three components its first segment, JFIF's, says are luma and
/// chroma, said to be RGB.
fn said_to_be_rgb(jpeg: &[u8]) -> Vec<u8> {
    let rest = jpeg
        .strip_prefix(b"\xFF\xD8\xFF\xE0\0\x10")
        .and_then(|segment| segment.get(14..))
        .expect("a JFIF segment comes first");
    [b"\xFF\xD8", ADOBE_RGB, rest].concat()
}

/// A lossless JPEG of the [`samples`] of components of these `names`, each
/// predicted from the one before it in its row (ITU-T T.81, annex H).
fn lossless(names: &[u8]) -> Vec<u8> {
    let channels = u8::try_from(names.len()).expect("there are three at most");
    let samples = samples(SIZE, channels);
    let row_length = usize::try_from(SIZE.0)
        .expect("it fits")
        .saturating_mul(names.len());
    let mut bits = Vec::new();
    let mut above = vec![128; names.len()];
    for row in samples.chunks(row_length) {
        for (predicted, sample) in above.iter().chain(row).zip(row) {
            let step = i32::from(*sample).saturating_sub((*predicted).into());
            let length = u32::BITS.saturating_sub(step.unsigned_abs().leading_zeros());
            // The code of a length is the length itself, in four bits.
            bits.extend(bits_of(length.try_into().expect("it is eight at most"), 4));
            let below = i32::from(step < 0_i32);
            bits.extend(bits_of(step.saturating_sub(below), length));
        }
        above = row.iter().take(names.len()).copied().collect();
    }
    // A byte of ones is followed by one of zeros, or it would be a marker.
    let data = packed(&bits, true).into_iter().flat_map(|byte| {
        let stuffed = (byte == 0xFF).then_some(0);
        iter::once(byte).chain(stuffed)
    });

    let [width, height] =
        <[u32; 2]>::from(SIZE).map(|side| u16::try_from(side).expect("it is short").to_be_bytes());
    let frame_length = channels.saturating_mul(3).saturating_add(8);
    let scan_length = channels.saturating_mul(2).saturating_add(6);
    let table =
        b"\xFF\xC4\0\x1C\0\0\0\0\x09\0\0\0\0\0\0\0\0\0\0\0\0\0\x01\x02\x03\x04\x05\x06\x07\x08";
    [
        b"\xFF\xD8".as_slice(),
        &[0xFF, WITHOUT_LOSS, 0, frame_length, 8],
        &height,
        &width,
        &[channels],
        &names
            .iter()
            .flat_map(|name| [*name, 0x11, 0])
            .collect::<Vec<_>>(),
        table,
        &[0xFF, 0xDA, 0, scan_length, channels],
        &names.iter().flat_map(|name| [*name, 0]).collect::<Vec<_>>(),
        &[1, 0, 0],
        &data.collect::<Vec<_>>(),
        b"\xFF\xD9",
    ]
    .concat()
}

/// What `master` is advised to do once it is said to be large.
fn told(mut master: SimpleMaster) -> Remedy {
    master.ladder = Ladder::new((nonzero(2001), nonzero(2000)));
    advice_of(&master).remedy
}

/// Check that the command a master is told makes a copy of its pixels.
fn assert_copied(what: &str, open: Open, bytes: &[u8]) {
    let mut master = open(bytes.to_vec()).expect("the master opens");
    let pixels = whole(&mut master);
    remedied(what, bytes, &told(master), &Held::Whole(&pixels));
}

/// [`assert_copied`] of a PNG.
fn assert_png_copied(kind: PngKind) {
    assert_copied(&format!("{kind:?}"), SimpleMaster::from_png, &kind.file());
}

/// Each colour type that may have a `tRNS` chunk, at each of its depths.
#[rstest]
fn a_pngs_command_makes_a_copy_of_its_pixels(
    #[values(
        (Grayscale, 1), (Grayscale, 2), (Grayscale, 4), (Grayscale, 8), (Grayscale, 16),
        (Rgb, 8), (Rgb, 16),
        (Indexed, 1), (Indexed, 2), (Indexed, 4), (Indexed, 8)
    )]
    (color, bits): (png::ColorType, u8),
    #[values(false, true)] is_keyed: bool,
    #[values(false, true)] is_interlaced: bool,
) {
    assert_png_copied(PngKind {
        color,
        bits,
        is_keyed,
        is_interlaced,
    });
}

#[rstest]
fn a_command_makes_a_copy_of_a_png_with_alpha(
    #[values(GrayscaleAlpha, Rgba)] color: png::ColorType,
    #[values(8, 16)] bits: u8,
    #[values(false, true)] is_interlaced: bool,
) {
    assert_png_copied(PngKind {
        color,
        bits,
        is_keyed: false,
        is_interlaced,
    });
}

/// Gray, and RGB.
#[rstest]
fn a_command_makes_a_copy_of_a_jpeg_without_loss(#[values(&[1], b"RGB")] names: &[u8]) {
    assert_copied("without loss", SimpleMaster::from_jpeg, &lossless(names));
}

#[rstest]
fn a_command_makes_a_copy_of_a_gray_jpeg(#[values(BASELINE, EXTENDED, BY_STEPS)] coding: u8) {
    let file = lossy((1, Samples::Luma), F_1_1, coding);
    assert_copied("gray", SimpleMaster::from_jpeg, &file);
}

/// Luma and chroma, the chroma sampled in every way, and the same said to be
/// RGB.
#[rstest]
fn a_command_makes_a_copy_of_a_jpeg_of_colours(
    #[values(BASELINE, EXTENDED, BY_STEPS)] coding: u8,
    #[values(F_1_1, F_1_2, F_1_4, F_2_1, F_2_2, F_2_4, F_4_1, F_4_2)] sampling: SamplingFactor,
    #[values(false, true)] is_rgb: bool,
) {
    let luma_and_chroma = lossy((3, Samples::Ycbcr), sampling, coding);
    let file = if is_rgb {
        said_to_be_rgb(&luma_and_chroma)
    } else {
        luma_and_chroma
    };
    assert_copied("three components", SimpleMaster::from_jpeg, &file);
}

/// Luma and chroma, the same said to be RGB, and gray.
#[rstest]
#[cfg_attr(windows, ignore = "libvips' builds for Windows have no such decoder")]
fn a_command_makes_a_copy_of_a_jpeg_in_arithmetic_coding(
    #[values(
        ARITHMETIC,
        ARITHMETIC_PROGRESSIVE,
        &said_to_be_rgb(ARITHMETIC),
        &said_to_be_rgb(ARITHMETIC_PROGRESSIVE),
        GRAY_ARITHMETIC,
        GRAY_ARITHMETIC_PROGRESSIVE
    )]
    file: &[u8],
) {
    assert_copied("arithmetic coding", SimpleMaster::from_jpeg, file);
}

#[test]
fn a_plain_kind_with_no_proven_conversion_is_told_in_words() {
    let one_to_one = F_1_1;
    for (what, bytes) in [
        ("CMYK", lossy((4, Samples::Cmyk), one_to_one, BASELINE)),
        (
            "YCCK",
            lossy((4, Samples::CmykAsYcck), one_to_one, BASELINE),
        ),
    ] {
        let mut master = jpeg(&bytes);
        // Of a size this server decodes: it is served all the same.
        assert_eq!(whole(&mut master).width(), SIZE.0, "{what}");
        let remedy = told(master);
        let expected = remedy_of(outside_the_matrix("a plain master", JPEG_INPUT));
        assert_eq!(remedy, expected, "{what}");
        // Made 8-bit sRGB, it is one of the kinds whose command is run.
        assert_eq!(after_the_words(&remedy), told(jpeg(JPEG)), "{what}");
    }
}

/// A sound JPEG of a kind that is not read: lossless, each colour in a scan
/// of its own.
const LOSSLESS: &[u8] = include_bytes!("../../../../../tests/fixtures/layout_lossless_planes.jpg");

/// The size of the master that `bytes` open to as a JPEG.
///
/// # Errors
///
/// The words they are refused with.
fn opened(bytes: &[u8]) -> Result<(NonZeroU32, NonZeroU32), String> {
    SimpleMaster::from_jpeg(bytes.to_vec())
        .map(|master| master.dimensions())
        .map_err(|err| err.to_string())
}

/// A JPEG that ends where its image data would start: a Huffman table, then
/// the segments `frame` and `scan`.
fn header(frame: &[u8], scan: &[u8]) -> Vec<u8> {
    let table = b"\xFF\xC4\0\x15\0\x01\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x01";
    [b"\xFF\xD8", table.as_slice(), frame, scan].concat()
}

/// The one scan of a gray JPEG that is not lossless.
const GRAY_SCAN: &[u8] = b"\xFF\xDA\0\x08\x01\x01\0\0\x3F\0";

#[test]
fn what_the_decoder_will_not_decode_is_refused_when_opened() {
    let planes = "a JPEG that is not read: Unsupported lossless Huffman JPEG configuration: only \
        8-bit grayscale or full-resolution interleaved YCbCr/RGB is supported";
    let refusal = outside_the_matrix(planes, JPEG_INPUT).to_string();
    assert_eq!(opened(LOSSLESS), Err(refusal));
}

/// The frame header and the first scan of gray samples of 8 bits and of 16, and
/// of RGB. Each sample is predicted from the one before it.
#[rstest]
#[case(
    b"\xFF\xCB\0\x0B\x08\0\x10\0\x10\x01\x01\x11\0",
    b"\xFF\xDA\0\x08\x01\x01\0\x01\0\0"
)]
#[case(
    b"\xFF\xCB\0\x0B\x10\0\x10\0\x10\x01\x01\x11\0",
    b"\xFF\xDA\0\x08\x01\x01\0\x01\0\0"
)]
#[case(
    b"\xFF\xCB\0\x11\x08\0\x10\0\x10\x03R\x11\0G\x11\0B\x11\0",
    b"\xFF\xDA\0\x0C\x03R\0G\0B\0\x01\0\0"
)]
fn a_lossless_jpeg_in_arithmetic_coding_is_refused(#[case] frame: &[u8], #[case] scan: &[u8]) {
    assert_eq!(
        opened(&header(frame, scan)),
        Err(
            "unsupported master: a lossless JPEG in arithmetic coding \u{2014} export it again \
            from its source"
                .to_owned()
        )
    );
}

#[test]
fn what_follows_a_jpeg_says_nothing_of_its_coding() {
    let lossless = [0xFF, 0xCB, 0, 0x0B, 8, 0, 0x10, 0, 0x10, 1, 1, 0x11, 0];
    let followed = [JPEG, &header(&lossless, b"")].concat();
    assert_eq!(opened(&followed), Ok((nonzero(1024), nonzero(768))));
}

/// A JPEG of one component in this `coding`, of samples of so many `bits`, that
/// ends where its image data would start. Its frame header follows `before`.
fn of_depth(before: &[u8], coding: u8, bits: u8) -> Vec<u8> {
    let frame = [0xFF, coding, 0, 0x0B, bits, 0, 0x10, 0, 0x10, 1, 1, 0x11, 0];
    header(&[before, &frame].concat(), GRAY_SCAN)
}

/// Bytes that fill up the space before a marker, and stray ones, are read past.
#[rstest]
fn a_jpeg_of_12_bit_samples_is_refused_as_that_in_each_coding(
    #[values(EXTENDED, BY_STEPS, ARITHMETIC_IN_ORDER, ARITHMETIC_BY_STEPS)] coding: u8,
    #[values(b"", b"\xFF", b"\xFF\xFF", b"\0\0\0")] before: &[u8],
) {
    let is_arithmetic = matches!(coding, ARITHMETIC_IN_ORDER | ARITHMETIC_BY_STEPS);
    let refusal = outside_as_a_jpeg("a JPEG of 12-bit samples", is_arithmetic).to_string();
    assert_eq!(opened(&of_depth(before, coding, 12)), Err(refusal));
}

#[rstest]
#[case(BASELINE, 12, "Baseline DCT")]
#[case(ARITHMETIC_IN_ORDER, 9, "Extended sequential DCT, arithmetic coding")]
#[case(ARITHMETIC_BY_STEPS, 16, "Progressive DCT, arithmetic coding")]
fn a_jpeg_of_a_depth_its_coding_does_not_have_is_corrupt(
    #[case] coding: u8,
    #[case] bits: u8,
    #[case] named: &str,
) {
    // Within a comment, the start of a frame header is none.
    let comment = b"\xFF\xFE\0\x08\xFF\xC9\0\x0B\x0C\0";
    assert_eq!(
        opened(&of_depth(comment, coding, bits)),
        Err(format!(
            "corrupt master: JPEG headers: Error parsing SOF segment. Reason:Unsupported \
            {bits}-bit sample precision for {named}"
        ))
    );
}

/// A 64×48 crop of [`PNG`] from 224, 232 as a lossless JPEG, which an Adobe
/// segment says is RGB.
const LOSSLESS_RGB: &[u8] = include_bytes!("../../../../../tests/fixtures/lossless_rgb.jpg");

/// The same samples, of which nothing says what they are: no segment, and
/// components of the names 1, 2 and 3.
const LOSSLESS_UNMARKED: &[u8] =
    include_bytes!("../../../../../tests/fixtures/lossless_unmarked.jpg");

/// The remedy of a lossless JPEG that is refused because it may be RGB or luma
/// and chroma.
fn remedy_of_an_unsaid_colour(file: &[u8]) -> Remedy {
    let refusal = "unsupported master: a lossless JPEG whose three components are not said to be \
        RGB, which the JPEG decoder takes for luma and chroma where libjpeg-turbo takes them for \
        RGB \u{2014} convert with: vips tiffsave \"in.jpg[fail_on=warning]\" out.tif --tile \
        --pyramid --compression deflate";
    assert_eq!(opened(file), Err(refusal.to_owned()));
    remedy_of(SimpleMaster::from_jpeg(file.to_vec()).expect_err("it is refused"))
}

#[test]
fn a_lossless_jpeg_that_names_no_colour_is_refused() {
    let remedy = remedy_of_an_unsaid_colour(LOSSLESS_UNMARKED);
    let pixels = whole(&mut jpeg(LOSSLESS_RGB));
    let held = Held::Whole(&pixels);
    remedied("no colour named", LOSSLESS_UNMARKED, &remedy, &held);
}

#[test]
fn a_lossless_jpeg_marked_rgb_is_served() {
    let stored = SimpleMaster::from_png(PNG.to_vec())
        .and_then(|mut source| {
            let crop = CropRect {
                x: 224,
                y: 232,
                width: nonzero(64),
                height: nonzero(48),
            };
            source.decode_crop(crop, (nonzero(64), nonzero(48)))
        })
        .expect("the source decodes");
    assert_eq!(decoded(jpeg(LOSSLESS_RGB)), Ok(stored));
}

#[test]
fn a_lossless_jpeg_marked_ycbcr_is_refused_and_not_converted() {
    let segments = LOSSLESS_UNMARKED
        .strip_prefix(b"\xFF\xD8")
        .expect("a start marker");
    let jfif = b"\xFF\xD8\xFF\xE0\0\x10JFIF\0\x01\x01\0\0\x01\0\x01\0\0";
    let marked = [jfif.as_slice(), segments].concat();
    let Commands {
        input,
        in_order,
        output,
        windows: _,
    } = remedy_of_an_unsaid_colour(&marked)
        .commands
        .expect("the remedy has commands");
    let said = run((input, &marked), &in_order, output).expect_err("the command fails");
    assert!(
        said.contains("Unsupported color conversion request"),
        "{said}"
    );
}

#[test]
fn a_jpeg_with_no_height_in_its_header_is_refused() {
    // Sequential, which the decoder reads, and progressive, which it does not,
    // in either coding.
    let first_of_steps = b"\xFF\xDA\0\x08\x01\x01\0\0\0\0";
    for (kind, scan) in [
        (BASELINE, GRAY_SCAN),
        (BY_STEPS, first_of_steps),
        (ARITHMETIC_IN_ORDER, GRAY_SCAN),
        (ARITHMETIC_BY_STEPS, first_of_steps),
    ] {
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

/// A 512×384 sequential JPEG in arithmetic coding.
const ARITHMETIC: &[u8] = include_bytes!("../../../../../tests/fixtures/rgb_arithmetic.jpg");

/// A 512×384 progressive JPEG in arithmetic coding, its chroma subsampled.
const ARITHMETIC_PROGRESSIVE: &[u8] =
    include_bytes!("../../../../../tests/fixtures/rgb_arithmetic_progressive.jpg");

/// A 203×149 sequential JPEG of one component in arithmetic coding.
const GRAY_ARITHMETIC: &[u8] = include_bytes!("../../../../../tests/fixtures/gray_arithmetic.jpg");

/// A 203×149 progressive JPEG of one component in arithmetic coding.
const GRAY_ARITHMETIC_PROGRESSIVE: &[u8] =
    include_bytes!("../../../../../tests/fixtures/gray_arithmetic_progressive.jpg");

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
    assert_eq!(
        (ARITHMETIC.len(), ARITHMETIC_PROGRESSIVE.len()),
        (11_370, 5_489)
    );
    for (whole, kept) in [
        (JPEG, 24_366),
        (JPEG, 48_732),
        (JPEG, 73_098),
        (PROGRESSIVE, 3_894),
        (ARITHMETIC, 5_685),
        (ARITHMETIC_PROGRESSIVE, 2_744),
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
    for file in [JPEG, PROGRESSIVE, ARITHMETIC, ARITHMETIC_PROGRESSIVE] {
        let endless = file.strip_suffix(b"\xFF\xD9").expect("an end marker");
        assert_eq!(decoded(jpeg(endless)), Err(CUT_SHORT.to_owned()));
    }
}

#[rstest]
fn a_jpeg_without_its_end_is_made_whole_by_its_command(
    #[values(JPEG, PROGRESSIVE, ARITHMETIC, ARITHMETIC_PROGRESSIVE)] file: &[u8],
) {
    let endless = file.strip_suffix(b"\xFF\xD9").expect("an end marker");
    let err = jpeg(endless)
        .encoded
        .decode(Layout::Rgb8, 1, 1)
        .expect_err("the image data has no end");
    let pixels = whole(&mut jpeg(file));
    let commands = after_the_words(&remedy_of(err));
    let copy = remedied("no end", endless, &commands, &Held::Whole(&pixels));
    assert!(copy.file == file, "the copy is another file");
}

#[test]
fn stray_bytes_between_header_segments_are_read_past() {
    for file in [JPEG, PROGRESSIVE, ARITHMETIC, ARITHMETIC_PROGRESSIVE] {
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
        let size = (nonzero(width), nonzero(height));
        assert_eq!(master.dimensions(), size);
        assert_eq!(master.describe(), Ladder::new(size).describe(None));
        assert_eq!(decoded(master), Err(refusal.to_owned()));
    }
}

#[test]
fn every_crop_is_cut_from_one_decode() {
    let mut master = SimpleMaster::from_png(PNG.to_vec()).expect("the master opens");
    let corner = CropRect {
        x: 0,
        y: 0,
        width: nonzero(2),
        height: nonzero(2),
    };
    let first = master
        .decode_crop(corner, (nonzero(2), nonzero(2)))
        .expect("the crop decodes");
    // With the file gone, only the pixels already decoded can answer.
    master.encoded = Encoded::Png(Vec::new());
    let again = master
        .decode_crop(corner, (nonzero(2), nonzero(2)))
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

/// How the pixels of a BMP are stored, in a header of 40 bytes or a longer one.
struct Bmp {
    /// Width and height. The rows of a height below zero are the first first.
    size: (u16, i32),
    /// Bits to a pixel.
    bits: u16,
    /// The number of its compression.
    compression: u32,
    /// The length its header says it has.
    header: u32,
    /// What follows the first 40 bytes of the header: masks, and the palette.
    between: Vec<u8>,
    /// Its pixels.
    data: Vec<u8>,
}

impl Bmp {
    /// One with no compression, whose bytes are samples of no picture, those
    /// that end a row among them.
    fn plain((width, height): (u16, i32), bits: u16, between: Vec<u8>) -> Self {
        let row = u32::from(width)
            .wrapping_mul(bits.into())
            .div_ceil(32)
            .wrapping_mul(4);
        let data = (0..height.unsigned_abs())
            .flat_map(|y| (0..row).map(move |x| sample_at(x, y, 1)))
            .collect();
        Self {
            size: (width, height),
            bits,
            compression: 0,
            header: 40,
            between,
            data,
        }
    }

    /// The file.
    fn file(&self) -> Vec<u8> {
        let start = u32::try_from(self.between.len())
            .expect("it is short")
            .wrapping_add(54);
        [
            b"BM\0\0\0\0\0\0\0\0".as_slice(),
            &start.to_le_bytes(),
            &self.header.to_le_bytes(),
            &u32::from(self.size.0).to_le_bytes(),
            &self.size.1.to_le_bytes(),
            &[1, 0],
            &self.bits.to_le_bytes(),
            &self.compression.to_le_bytes(),
            &[0; 20],
            &self.between,
            &self.data,
        ]
        .concat()
    }
}

/// A BMP of 24 bits to a pixel that holds an RGB picture.
fn bmp_of_rgb((width, height): (u16, u16), samples: Vec<u8>) -> Vec<u8> {
    let length = usize::from(width).wrapping_mul(3);
    let padding = length.next_multiple_of(4).wrapping_sub(length);
    let data = samples
        .chunks(length)
        .rev()
        .flat_map(|row| {
            let (pixels, _) = row.as_chunks::<3>();
            pixels
                .iter()
                .flat_map(|[red, green, blue]| [*blue, *green, *red])
                .chain(iter::repeat_n(0, padding))
        })
        .collect();
    Bmp {
        data,
        ..Bmp::plain((width, height.into()), 24, Vec::new())
    }
    .file()
}

/// A palette of `count` colours, each of so many bytes, that are all unlike.
fn palette(count: u16, bytes: usize) -> Vec<u8> {
    (0..count)
        .flat_map(|index| {
            let [low, _] = index.to_le_bytes();
            [low.wrapping_mul(73), !low, low.wrapping_mul(151), 0]
                .into_iter()
                .take(bytes)
        })
        .collect()
}

/// A BMP in run lengths, of 8 bits or of 4: in each row a run, three pixels of
/// their own, and a run.
fn in_runs(bits: u16) -> Bmp {
    let (compression, own): (u32, &[u8]) = if bits == 8 {
        (1, &[0, 3, 1, 2, 3, 0])
    } else {
        (2, &[0, 3, 0x12, 0x30])
    };
    let data = (0_u8..=255)
        .flat_map(|row| {
            let end = [0, u8::from(row == 255)];
            [&[200, row], own, &[54, !row], &end].concat()
        })
        .collect();
    Bmp {
        compression,
        data,
        ..Bmp::plain((257, 256), bits, palette(1 << bits, 4))
    }
}

/// The BMP whose header is the oldest, of 12 bytes, which has sides of 16 bits
/// and a palette of three bytes to a colour.
fn oldest_bmp((width, height): (u16, u16), bits: u16) -> Vec<u8> {
    let colours = palette(1 << bits, 3);
    let start = u32::try_from(colours.len())
        .expect("it is short")
        .wrapping_add(26);
    [
        b"BM\0\0\0\0\0\0\0\0".as_slice(),
        &start.to_le_bytes(),
        &[12, 0, 0, 0],
        &width.to_le_bytes(),
        &height.to_le_bytes(),
        &[1, 0],
        &bits.to_le_bytes(),
        &colours,
        &Bmp::plain((width, height.into()), bits, Vec::new()).data,
    ]
    .concat()
}

/// The masks of red, green, blue and alpha of a BMP of 32 bits, and the rest of
/// a header of 108 bytes.
fn masks_with_alpha() -> Vec<u8> {
    let masks = [0xFF_0000_u32, 0xFF00, 0xFF, 0xFF00_0000].map(u32::to_le_bytes);
    [masks.as_flattened(), b"BGRs", &[0; 48]].concat()
}

/// A BMP of 32 bits with a mask for alpha.
fn bmp_with_alpha() -> Vec<u8> {
    Bmp {
        compression: 3,
        header: 108,
        ..Bmp::plain((257, 256), 32, masks_with_alpha())
    }
    .file()
}

/// Of each number of bits, and in runs, from the last row up or the first down.
#[rstest]
#[case::bits_1(Bmp::plain((64, 256), 1, palette(2, 4)).file())]
#[case::bits_4(Bmp::plain((64, 256), 4, palette(16, 4)).file())]
#[case::bits_8(Bmp::plain((257, 256), 8, palette(256, 4)).file())]
#[case::bits_24(Bmp::plain((257, 256), 24, Vec::new()).file())]
#[case::bits_24_down(Bmp::plain((257, -255), 24, Vec::new()).file())]
#[case::bits_32(Bmp::plain((257, 256), 32, Vec::new()).file())]
#[case::runs_of_8(in_runs(8).file())]
#[case::runs_of_4(in_runs(4).file())]
#[case::oldest(oldest_bmp((257, 256), 8))]
fn a_bmps_command_makes_a_copy_of_its_pixels(#[case] file: Vec<u8>) {
    assert_copied("a BMP", SimpleMaster::from_bmp, &file);
}

#[test]
fn the_alpha_of_a_bmp_is_laid_over_white() {
    let file = bmp_with_alpha();
    let served = attempted(&file).expect("it is served");
    assert_eq!(served, flattened_by_vips(ODD, "in.bmp", &file));
}

/// The remedy of a BMP that is refused for its rows.
fn remedy_of_short_rows(file: &[u8], bits: u16, row: u32) -> Remedy {
    let refusal = SimpleMaster::from_bmp(file.to_vec()).expect_err("it is refused");
    assert!(
        refusal.to_string().starts_with(&format!(
            "unsupported master: a BMP of {bits} bits to a pixel in rows of {row} bytes, which \
            the BMP decoder reads wrongly unless they are a multiple of 4 \u{2014} convert with: \
            vips tiffsave \"in.bmp[fail_on=warning]\" out.tif"
        )),
        "{refusal}"
    );
    remedy_of(refusal)
}

/// The decoder takes the bytes that end a row for the first of the next.
#[rstest]
fn a_bmp_of_few_bits_in_padded_rows_is_refused_with_a_command(
    #[values((33, 1, 5), (257, 1, 33), (33, 4, 17), (257, 4, 129))] (width, bits, row): (
        u16,
        u16,
        u32,
    ),
) {
    let newer = Bmp::plain((width, 256), bits, palette(1 << bits, 4)).file();
    for file in [newer, oldest_bmp((width, 256), bits)] {
        let remedy = remedy_of_short_rows(&file, bits, row);
        let pixels = read_by_vips((width, 256), "in.bmp", &file);
        remedied("padded rows", &file, &remedy, &Held::Whole(&pixels));
    }
}

/// The decoder makes black of run lengths without a palette, and moves the
/// samples of 8 bits.
#[test]
fn a_bmp_that_lacks_its_palette_is_corrupt() {
    for (bits, compression) in [(8, 0), (8, 1), (32, 1), (32, 2), (24, 1)] {
        let file = Bmp {
            compression,
            ..Bmp::plain((64, 4), bits, Vec::new())
        }
        .file();
        let refusal = attempted(&file).expect_err("it is refused").to_string();
        assert!(
            refusal.starts_with("corrupt master: BMP "),
            "{bits}, {compression}: {refusal}"
        );
    }
}

#[test]
fn a_bmp_of_a_kind_that_is_not_read_is_unsupported() {
    let file = Bmp {
        compression: 4,
        ..Bmp::plain((64, 4), 24, Vec::new())
    }
    .file();
    let refusal = SimpleMaster::from_bmp(file).expect_err("it is refused");
    let words = "a BMP that is not read: Unsupported BMP compression scheme";
    assert_eq!(
        refusal.to_string(),
        outside_the_matrix(words, BMP_INPUT).to_string()
    );
}

#[test]
fn a_bmp_that_ends_in_its_header_is_corrupt() {
    let file = Bmp::plain((64, 4), 24, Vec::new()).file();
    for kept in 2..54 {
        let cut = file.get(..kept).expect("it is longer").to_vec();
        let refusal = SimpleMaster::from_bmp(cut).expect_err("it is refused");
        assert!(
            refusal.to_string().starts_with("corrupt master: BMP "),
            "{kept}: {refusal}"
        );
    }
}

/// The decoder says so of a few kinds alone.
#[rstest]
#[case::bits_1(Bmp::plain((64, 256), 1, palette(2, 4)).file())]
#[case::bits_8(Bmp::plain((257, 256), 8, palette(256, 4)).file())]
#[case::bits_16(Bmp::plain((257, 256), 16, Vec::new()).file())]
#[case::bits_24(Bmp::plain((257, 256), 24, Vec::new()).file())]
#[case::bits_32(Bmp::plain((257, 256), 32, Vec::new()).file())]
#[case::alpha(bmp_with_alpha())]
#[case::runs_of_8(in_runs(8).file())]
#[case::runs_of_4(in_runs(4).file())]
fn a_bmp_cut_short_is_an_error_and_never_a_picture(#[case] file: Vec<u8>) {
    attempted(&file).expect("it is sound whole");
    // Four bytes are more than any padding.
    let but_the_last = file.len().saturating_sub(4);
    let parts = (0..32).map(|part| file.len().saturating_mul(part) / 32);
    for kept in parts.chain([but_the_last]) {
        let cut = file.get(..kept).expect("it is shorter");
        assert!(attempted(cut).is_err(), "{kept} of {} bytes", file.len());
    }
}

/// Transparent pixels, frames that cover their screen or not, and samples of
/// more than 8 bits.
#[rstest]
#[case::gif(SimpleMaster::from_gif, saved_as(ODD, &odd_samples(3), "gifsave", "out.gif"))]
#[case::keyed_gif(SimpleMaster::from_gif, saved_with_alpha("gifsave", "out.gif"))]
#[case::webp(SimpleMaster::from_webp, saved_as(ODD, &odd_samples(3), "webpsave", "out.webp"))]
#[case::webp_with_alpha(SimpleMaster::from_webp, saved_with_alpha("webpsave", "out.webp"))]
#[case::frame_with_alpha(SimpleMaster::from_webp, webp_of_a_part(true))]
#[case::pgm(SimpleMaster::from_pnm, pnm_of_bytes(ODD, &odd_samples(1)))]
#[case::deep_ppm(
    SimpleMaster::from_pnm,
    pnm(ODD, u16::MAX, &odd_samples(3).into_iter().map(|low| u16::from_be_bytes([!low, low])).collect::<Vec<_>>())
)]
fn a_command_makes_a_copy_of_the_pixels(#[case] open: Open, #[case] file: Vec<u8>) {
    assert_copied("a kind decoded whole", open, &file);
}

/// `vips` reads each of these another way than it is served.
#[rstest]
#[case::bare_screen(SimpleMaster::from_gif, gif_header((8, 6), (1, 0), (7, 6)), GIF_INPUT)]
#[case::narrow_frame(SimpleMaster::from_gif, gif_header((8, 6), (0, 0), (7, 6)), GIF_INPUT)]
#[case::frame_of_a_webp(SimpleMaster::from_webp, webp_of_a_part(false), WEBP_INPUT)]
#[case::white_of_100(SimpleMaster::from_pnm, pnm((1, 1), 100, &[1]), PNM_INPUT)]
#[case::bits_16(
    SimpleMaster::from_bmp,
    Bmp::plain((257, 256), 16, Vec::new()).file(),
    BMP_INPUT
)]
#[case::alpha(SimpleMaster::from_bmp, bmp_with_alpha(), BMP_INPUT)]
fn a_kind_that_vips_reads_another_way_is_told_in_words(
    #[case] open: Open,
    #[case] file: Vec<u8>,
    #[case] input: &'static str,
) {
    let remedy = told(open(file).expect("its header is whole"));
    assert_eq!(remedy, Remedy::made_plain_first(input));
}

/// A GIF of a screen, and of a frame of a size at a place, of whose pixels there
/// are two.
fn gif_header(screen: (u16, u16), corner: (u16, u16), size: (u16, u16)) -> Vec<u8> {
    let sides = |(across, down): (u16, u16)| [across.to_le_bytes(), down.to_le_bytes()].concat();
    [
        b"GIF87a".as_slice(),
        &sides(screen),
        // A palette of two colours.
        b"\x80\0\0\0\0\0\xFF\xFF\xFF\x2C",
        &sides(corner),
        &sides(size),
        // No palette of its own, and the first bytes of its pixels.
        b"\0\x02\x02\x4C\x01\0;",
    ]
    .concat()
}

/// A WebP of this size that ends where its pixels would start.
fn webp_header(size: (u32, u32)) -> Vec<u8> {
    webp(&[webp_canvas(0, size), b"VP8L\0\0\0\0".to_vec()])
}

#[rstest]
#[case::gif(SimpleMaster::from_gif, gif_header((20_000, 14_000), (0, 0), (20_000, 14_000)), "in.gif")]
#[case::webp(SimpleMaster::from_webp, webp_header((20_000, 14_000)), "in.webp")]
#[case::bmp(
    SimpleMaster::from_bmp,
    Bmp { data: Vec::new(), ..Bmp::plain((20_000, 14_000), 24, Vec::new()) }.file(),
    "in.bmp"
)]
#[case::pnm(SimpleMaster::from_pnm, b"P6 20000 14000 255\n".to_vec(), "in.ppm")]
fn a_header_past_the_ceiling_is_refused(
    #[case] open: Open,
    #[case] file: Vec<u8>,
    #[case] input: &str,
) {
    let refusal = open(file).expect_err("it is past the ceiling");
    assert!(
        refusal.to_string().starts_with(&format!(
            "limit exceeded: 20000\u{d7}14000 exceeds the whole-decode ceiling of 268435456 \
            pixels; masters this large must be pyramidal \u{2014} convert with: vips tiffsave \
            \"{input}[fail_on=warning]\" out.tif"
        )),
        "{refusal}"
    );
}

/// One side alone is past what the decoders take by themselves.
#[rstest]
#[case::bmp(bmp_of_rgb((16_385, 1), samples((16_385, 1), 3)))]
#[case::tall_bmp(bmp_of_rgb((1, 16_385), samples((1, 16_385), 3)))]
#[case::pnm(pnm_of_bytes((16_385, 1), &samples((16_385, 1), 3)))]
#[case::tall_pnm(pnm_of_bytes((1, 16_385), &samples((1, 16_385), 3)))]
fn a_long_side_is_no_reason_to_refuse(#[case] file: Vec<u8>) {
    let pixels = attempted(&file).expect("it is served");
    let (width, height) = (pixels.width(), pixels.height());
    assert_eq!(width.max(height), 16_385);
    assert!(pixels.data() == samples((width, height), 3), "its samples");
}

#[test]
fn a_frame_past_the_ceiling_is_not_decoded_for_a_small_screen() {
    let file = gif_header((2, 2), (0, 0), (20_000, 14_000));
    let refusal = attempted(&file).expect_err("it is too large");
    assert_eq!(
        refusal.to_string(),
        CodecError::corrupt(format!("GIF decode: {}", gif::DecodingError::OutOfMemory)).to_string()
    );
}

#[test]
fn a_gif_without_a_frame_is_refused_when_opened() {
    let file = b"GIF89a\x08\0\x06\0\0\0\0;;;";
    let refusal = SimpleMaster::from_gif(file.to_vec()).expect_err("there is no picture");
    assert_eq!(
        refusal.to_string(),
        "corrupt master: GIF decode: there is no frame"
    );
}

/// The decoder would not miss the last byte, which is no pixel's.
#[test]
fn a_webp_shorter_than_it_states_is_refused_when_opened() {
    let whole = include_bytes!("../../../../../tests/fixtures/rgb_plain.webp");
    let (_, cut) = whole.split_last().expect("it has bytes");
    for file in [cut, b"RIFF\0\0"] {
        let refusal = SimpleMaster::from_webp(file.to_vec()).expect_err("it is cut");
        assert_eq!(
            refusal.to_string(),
            "corrupt master: the WebP ends before the length it states, so the file is cut short"
        );
    }
}

#[test]
fn a_pnm_of_no_size_is_corrupt() {
    for (file, refusal) in [
        (
            "P5 0 1 255\n",
            "the header declares 0\u{d7}1, an image with no pixels",
        ),
        (
            "P5 1 4294967296 255\n",
            "PNM headers: no size an image may have",
        ),
        (
            "P5 1 1 65536\n",
            "PNM decode: MAX value 65536 is not between 1 and 65535",
        ),
    ] {
        let err = SimpleMaster::from_pnm(file.into()).expect_err("it is refused");
        assert_eq!(err.to_string(), format!("corrupt master: {refusal}"));
    }
}

/// libvips' `web` build for Windows reads neither a BMP nor a PNM.
#[test]
fn a_command_names_the_build_it_needs_on_windows() {
    let needs = " \u{2014} this command needs libvips' `all` build";
    for (input, end) in [
        (JPEG_INPUT, ""),
        (PNG_INPUT, ""),
        (GIF_INPUT, ""),
        (WEBP_INPUT, ""),
        (BMP_INPUT, needs),
        (PNM_INPUT, needs),
    ] {
        let remedy = Remedy::commands(Commands::direct(input));
        assert_eq!(
            remedy.told(true),
            format!("{}{end}", remedy.told(false)),
            "{input}"
        );
    }
}
