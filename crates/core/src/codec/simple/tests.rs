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
use moxcms::ColorProfile;
use png::{
    ColorType::{Grayscale, GrayscaleAlpha, Indexed, Rgb, Rgba},
    chunk::IDAT,
};
use rstest::rstest;
use tiff::encoder::compression::{CompressionAlgorithm as _, Deflate};

use super::*;
use crate::{
    codec::{
        DEFAULT_MAX_DECODE_PIXELS, open_master,
        tests::{
            Held, LONG_SIDE, ODD, advice_of, after_the_words, answered, assert_near, attempted,
            converted_by_vips, decoded_by_vips, exif_of, flattened_by_vips, nonzero, odd_samples,
            pnm, pnm_of_bytes, remedied, remedy_of, run, sample_at, saved_as, saved_with_alpha,
            webp, webp_canvas, webp_chunk, webp_of_a_part, webp_pixels, whole,
        },
    },
    colour::tests::{encoded, exif_naming},
    encode::{JpegQuality, encode},
    grammar::Format,
    image::Picture,
};

/// The master `bytes` open to, one of a kind that is decoded whole.
type Open = fn(Vec<u8>, NonZeroU64, &Engine) -> Result<SimpleMaster, CodecError>;

/// The file of a kind that holds an RGB picture of this size and these samples.
type Made = fn((u16, u16), &[u8]) -> Vec<u8>;

/// The answer this server gives in a `format` that holds this picture.
fn answer_of((width, height): (u16, u16), samples: &[u8], format: Format) -> Vec<u8> {
    let raster = Raster::new(width.into(), height.into(), Layout::Rgb8, samples.to_vec());
    encode(
        &Picture::Opaque(raster.expect("it is whole")),
        format,
        JpegQuality::DEFAULT,
    )
    .expect("the raster encodes")
}

#[rstest]
#[case::png(|size, samples: &[u8]| answer_of(size, samples, Format::Png), SimpleMaster::from_png, "in.png")]
#[case::jpeg(
    |size, samples: &[u8]| answer_of(size, samples, Format::Jpg),
    SimpleMaster::from_jpeg,
    "in.jpg"
)]
#[case::gif(|size, samples: &[u8]| answer_of(size, samples, Format::Gif), SimpleMaster::from_gif, "in.gif")]
#[case::webp(
    |size, samples: &[u8]| answer_of(size, samples, Format::Webp),
    SimpleMaster::from_webp,
    "in.webp"
)]
#[case::bmp(bmp_of_rgb, SimpleMaster::from_bmp, "in.bmp")]
#[case::pnm(pnm_of_bytes, SimpleMaster::from_pnm, "in.ppm")]
fn a_large_master_is_advised_to_become_a_pyramid(
    #[case] made: Made,
    #[case] open: Open,
    #[case] input: &str,
) {
    let bytes = made((2001, 2000), &samples((2001, 2000), 3));
    let mut master = open(bytes.clone(), DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .expect("the master opens");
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
        let master = SimpleMaster::opened(
            (width, 1),
            DEFAULT_MAX_DECODE_PIXELS,
            (
                Encoded::Png(Vec::new()),
                Layout::Gray8,
                Engine::default().conversion(None, Model::Gray, Depth::Eight),
            ),
            remedy,
        )
        .expect("the size is under the ceiling");
        assert_eq!(master.advisories().len(), advised, "{width}\u{d7}1");
    }
}

/// Of a kind of each: 512×384 pixels, which are 196,608.
#[rstest]
#[case::png(PNG, "in.png")]
#[case::jpeg(include_bytes!("../../../../../tests/fixtures/rgb_progressive.jpg"), "in.jpg")]
fn a_master_past_the_ceiling_it_is_opened_under_is_refused(
    #[case] file: &'static [u8],
    #[case] input: &str,
) {
    let under = |pixels| {
        let ceiling = NonZeroU64::new(pixels).expect("not zero");
        open_master(Cursor::new(file), ceiling, &Engine::default())
    };
    let mut master = under(196_608).expect("it is as large as the ceiling");
    let served = whole(master.as_mut());
    assert_eq!((served.width(), served.height()), (512, 384));
    assert_eq!(
        under(196_607).map(|_| ()).map_err(|err| err.to_string()),
        Err(format!(
            "limit exceeded: 512\u{d7}384 exceeds the whole-decode ceiling of 196607 pixels; \
            masters this large must be pyramidal \u{2014} convert with: vips tiffsave \
            \"{input}[fail_on=warning]\" out.tif --tile --pyramid --compression deflate"
        ))
    );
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
    let err = SimpleMaster::from_png(bytes.clone(), DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .expect_err("it is past the ceiling");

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
/// See [`BASELINE`].
const ARITHMETIC_WITHOUT_LOSS: u8 = 0xCB;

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
    let mut master = open(
        bytes.to_vec(),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the master opens");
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
    SimpleMaster::from_jpeg(
        bytes.to_vec(),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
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

/// A 384×384 lossless JPEG of one component in arithmetic coding.
const GRAY_LOSSLESS_ARITHMETIC: &[u8] =
    include_bytes!("../../../../../tests/fixtures/gray_lossless_arithmetic.jpg");

/// A 128×96 lossless JPEG in arithmetic coding, which an Adobe segment says is
/// RGB.
const RGB_LOSSLESS_ARITHMETIC: &[u8] =
    include_bytes!("../../../../../tests/fixtures/rgb_lossless_arithmetic.jpg");

/// A 128×96 sequential JPEG of 12-bit samples.
const TWELVE_BIT: &[u8] = include_bytes!("../../../../../tests/fixtures/gray_12_bit.jpg");

/// A 128×96 hierarchical JPEG, its first frame at half size.
const HIERARCHICAL: &[u8] = include_bytes!("../../../../../tests/fixtures/gray_hierarchical.jpg");

/// The refusal of a JPEG for `what` it is, where libvips does not read it.
fn exported_again(what: &str) -> String {
    format!("unsupported master: {what} \u{2014} export it again from its source")
}

#[test]
fn a_large_lossless_jpeg_in_arithmetic_coding_is_told_no_command() {
    for file in [GRAY_LOSSLESS_ARITHMETIC, RGB_LOSSLESS_ARITHMETIC] {
        let remedy = told(jpeg(file));
        assert_eq!(remedy, Remedy::words("export it again from its source"));
    }
}

#[test]
fn a_lossless_jpeg_in_arithmetic_coding_that_names_no_colour_is_refused_in_words() {
    let segments = RGB_LOSSLESS_ARITHMETIC
        .strip_prefix(b"\xFF\xD8")
        .and_then(|marked| marked.strip_prefix(ADOBE_RGB))
        .expect("an Adobe segment comes first");
    assert_eq!(
        opened(&[b"\xFF\xD8", segments].concat()),
        Err(exported_again(
            "a lossless JPEG whose three components are not said to be RGB, which the JPEG \
            decoder takes for luma and chroma"
        ))
    );
}

/// The frame header and the first scan: samples of 16 bits, two components, and
/// three of which the scan holds one. Each sample is predicted from the one
/// before it.
#[rstest]
#[case(
    "a JPEG of 16-bit samples",
    b"\xFF\xCB\0\x0B\x10\0\x10\0\x10\x01\x01\x11\0",
    b"\xFF\xDA\0\x08\x01\x01\0\x01\0\0"
)]
#[case(
    "a JPEG of 2 components",
    b"\xFF\xCB\0\x0E\x08\0\x10\0\x10\x02\x01\x11\0\x02\x11\0",
    b"\xFF\xDA\0\x0A\x02\x01\0\x02\0\x01\0\0"
)]
#[case(
    "a JPEG that is not read: Lossless arithmetic JPEG requires the arith feature and 8-bit \
        grayscale or full-resolution interleaved YCbCr/RGB",
    b"\xFF\xCB\0\x11\x08\0\x10\0\x10\x03R\x11\0G\x11\0B\x11\0",
    b"\xFF\xDA\0\x08\x01R\0\x01\0\0"
)]
fn a_lossless_jpeg_in_arithmetic_coding_that_is_not_read_is_refused_in_words(
    #[case] what: &str,
    #[case] frame: &[u8],
    #[case] scan: &[u8],
) {
    assert_eq!(opened(&header(frame, scan)), Err(exported_again(what)));
}

#[test]
fn what_follows_a_jpeg_says_nothing_of_its_kind() {
    let followed = [JPEG, HIERARCHICAL].concat();
    assert_eq!(opened(&followed), Ok((nonzero(1024), nonzero(768))));
}

/// A JPEG of one component in this `coding`, of samples of so many `bits`, that
/// ends where its image data would start. Its frame header follows `before`.
fn of_depth(before: &[u8], coding: u8, bits: u8) -> Vec<u8> {
    let frame = [0xFF, coding, 0, 0x0B, bits, 0, 0x10, 0, 0x10, 1, 1, 0x11, 0];
    header(&[before, &frame].concat(), GRAY_SCAN)
}

#[test]
fn a_twelve_bit_jpeg_is_refused() {
    let refusal = exported_again("a JPEG of 12-bit samples");
    assert_eq!(opened(TWELVE_BIT), Err(refusal));
}

/// Bytes that fill up the space before a marker, and stray ones, are read past.
#[rstest]
fn a_jpeg_of_12_bit_samples_is_refused_as_that_in_each_coding(
    #[values(
        EXTENDED,
        BY_STEPS,
        WITHOUT_LOSS,
        ARITHMETIC_IN_ORDER,
        ARITHMETIC_BY_STEPS,
        ARITHMETIC_WITHOUT_LOSS
    )]
    coding: u8,
    #[values(b"", b"\xFF", b"\xFF\xFF", b"\0\0\0")] before: &[u8],
) {
    let refusal = exported_again("a JPEG of 12-bit samples");
    assert_eq!(opened(&of_depth(before, coding, 12)), Err(refusal));
}

#[test]
fn a_hierarchical_jpeg_is_refused() {
    let refusal = exported_again("a hierarchical JPEG");
    assert_eq!(opened(HIERARCHICAL), Err(refusal));
}

/// The header of all its frames, and that of a frame which adds to another, in
/// each coding (ITU-T T.81, Table B.1).
#[rstest]
fn a_jpeg_with_a_frame_of_a_hierarchy_is_refused_as_hierarchical(
    #[values(0xC5, 0xC6, 0xC7, 0xCD, 0xCE, 0xCF, 0xDE)] frame: u8,
) {
    let refusal = exported_again("a hierarchical JPEG");
    assert_eq!(opened(&of_depth(b"", frame, 8)), Err(refusal));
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
    remedy_of(
        SimpleMaster::from_jpeg(file.to_vec(), DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
            .expect_err("it is refused"),
    )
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
    let stored =
        SimpleMaster::from_png(PNG.to_vec(), DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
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
const CUT_SHORT: &str = if cfg!(windows) {
    "corrupt master: the JPEG's image data ends before the file says it does, so the file may be \
    cut short, or lack only its end, which can be written without loss \u{2014} copy it again \
    from its source; only if you have looked at the picture and it is whole, then write a copy \
    of it with the two bytes FF D9 after its last"
} else {
    "corrupt master: the JPEG's image data ends before the file says it does, so the file may be \
    cut short, or lack only its end, which can be written without loss \u{2014} copy it again \
    from its source; only if you have looked at the picture and it is whole, then convert with: \
    { cat in.jpg; printf '\\377\\331'; } > out.jpg"
};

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
    SimpleMaster::from_jpeg(
        bytes.to_vec(),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the header is whole")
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
        (GRAY_LOSSLESS_ARITHMETIC, 6_128),
        (RGB_LOSSLESS_ARITHMETIC, 3_970),
    ] {
        let cut = whole.get(..kept).expect("the fixture is longer");
        assert_eq!(
            decoded(jpeg(cut)),
            Err(CUT_SHORT.to_owned()),
            "{kept} bytes"
        );
    }
}

/// A fault of `zune-jpeg`, held until a release corrects it: the missing data is
/// taken for zeros. This test then fails, and is to expect [`CUT_SHORT`].
#[test]
fn a_progressive_jpeg_cut_inside_a_scan_is_served_while_the_decoder_reads_it() {
    // The cut is inside the seventh scan of ten, and an end marker follows it.
    let cut = PROGRESSIVE.get(..4_672).expect("the fixture is longer");
    let ended = [cut, b"\xFF\xD9"].concat();
    let served = decoded(jpeg(&ended)).expect("the decoder reads it");
    let whole = decoded(jpeg(PROGRESSIVE)).expect("the fixture is whole");
    assert_eq!(
        (served.width(), served.height()),
        (whole.width(), whole.height())
    );
    assert!(served != whole, "the picture is the whole file's");
}

#[test]
fn a_jpeg_without_its_end_marker_is_refused_like_a_cut_one() {
    for file in [
        JPEG,
        PROGRESSIVE,
        ARITHMETIC,
        ARITHMETIC_PROGRESSIVE,
        GRAY_LOSSLESS_ARITHMETIC,
        RGB_LOSSLESS_ARITHMETIC,
    ] {
        let endless = file.strip_suffix(b"\xFF\xD9").expect("an end marker");
        assert_eq!(decoded(jpeg(endless)), Err(CUT_SHORT.to_owned()));
    }
}

#[test]
fn a_jpeg_without_its_end_is_told_in_words_on_windows() {
    let endless = JPEG.strip_suffix(b"\xFF\xD9").expect("an end marker");
    let err = decode_jpeg_in(endless, |own| own).expect_err("the image data has no end");
    let remedy = remedy_of(undecoded_jpeg(&err, Coding::of(endless)));
    assert_eq!(
        remedy.told(true),
        "copy it again from its source; only if you have looked at the picture and it is whole, \
        then write a copy of it with the two bytes FF D9 after its last"
    );
}

#[rstest]
fn a_jpeg_without_its_end_is_made_whole_by_its_command(
    #[values(JPEG, PROGRESSIVE, ARITHMETIC, ARITHMETIC_PROGRESSIVE)] file: &[u8],
) {
    let endless = file.strip_suffix(b"\xFF\xD9").expect("an end marker");
    let master = jpeg(endless);
    let err = master
        .encoded
        .decode(&master.colour, Layout::Rgb8, (1, 1))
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
        let master = SimpleMaster::from_png(cut, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
            .expect("the header is whole");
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
            SimpleMaster::from_png(
                CUT_PNG.to_vec(),
                DEFAULT_MAX_DECODE_PIXELS,
                &Engine::default(),
            ),
            (512, 384),
            "corrupt master: PNG decode: unexpected end of file",
        ),
        (
            SimpleMaster::from_jpeg(
                CUT_JPEG.to_vec(),
                DEFAULT_MAX_DECODE_PIXELS,
                &Engine::default(),
            ),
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
    let mut master =
        SimpleMaster::from_png(PNG.to_vec(), DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
            .expect("the master opens");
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
    let err = SimpleMaster::from_png(bytes, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .expect_err("there is no palette");
    assert_eq!(
        err.to_string(),
        "corrupt master: PNG headers: an indexed image has no palette"
    );
}

/// A BMP of these `parts`, which follow its first 10 bytes: its signature, its
/// length and four that are kept free. `ImageMagick`, by which `vips` reads
/// one, refuses a file of another length than it states, and did not before its
/// version 7.1.2-36.
fn stating_its_length(parts: &[&[u8]]) -> Vec<u8> {
    let after = parts.concat();
    let length = after.len().saturating_add(10);
    let stated = u32::try_from(length).expect("it is short").to_le_bytes();
    [b"BM", stated.as_slice(), &[0; 4], &after].concat()
}

/// How the pixels of a BMP are stored, in a header of 40 bytes or a longer one.
struct Bmp {
    /// Width and height.
    size: (u16, u16),
    /// Whether its first row is the first of the picture, and not the last.
    runs_down: bool,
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
    fn plain((width, height): (u16, u16), bits: u16, between: Vec<u8>) -> Self {
        let row = u32::from(width)
            .wrapping_mul(bits.into())
            .div_ceil(32)
            .wrapping_mul(4);
        let data = (0..u32::from(height))
            .flat_map(|y| (0..row).map(move |x| sample_at(x, y, 1)))
            .collect();
        Self {
            size: (width, height),
            runs_down: false,
            bits,
            compression: 0,
            header: 40,
            between,
            data,
        }
    }

    /// The file.
    fn file(&self) -> Vec<u8> {
        let height = i32::from(self.size.1);
        let stated = if self.runs_down {
            height.wrapping_neg()
        } else {
            height
        };
        let start = u32::try_from(self.between.len())
            .expect("it is short")
            .wrapping_add(54);
        stating_its_length(&[
            &start.to_le_bytes(),
            &self.header.to_le_bytes(),
            &u32::from(self.size.0).to_le_bytes(),
            &stated.to_le_bytes(),
            &[1, 0],
            &self.bits.to_le_bytes(),
            &self.compression.to_le_bytes(),
            &[0; 20],
            &self.between,
            &self.data,
        ])
    }
}

/// A BMP of 24 bits to a pixel that holds an RGB picture.
fn bmp_of_rgb((width, height): (u16, u16), samples: &[u8]) -> Vec<u8> {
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
        ..Bmp::plain((width, height), 24, Vec::new())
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
    stating_its_length(&[
        &start.to_le_bytes(),
        &[12, 0, 0, 0],
        &width.to_le_bytes(),
        &height.to_le_bytes(),
        &[1, 0],
        &bits.to_le_bytes(),
        &colours,
        &Bmp::plain((width, height), bits, Vec::new()).data,
    ])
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
#[case::bits_24_down(Bmp { runs_down: true, ..Bmp::plain((257, 255), 24, Vec::new()) }.file())]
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
    let refusal =
        SimpleMaster::from_bmp(file.to_vec(), DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
            .expect_err("it is refused");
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
        let pixels = decoded_by_vips((width, 256), "in.bmp", &file);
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
        compression: 7,
        ..Bmp::plain((64, 4), 24, Vec::new())
    }
    .file();
    let refusal = SimpleMaster::from_bmp(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .expect_err("it is refused");
    let words = "a BMP that is not read: Unsupported BMP compression scheme";
    assert_eq!(
        refusal.to_string(),
        outside_the_matrix(words, BMP_INPUT).to_string()
    );
}

/// The operator has a BMP, whatever it holds.
#[test]
fn the_remedy_of_a_bmp_that_holds_a_png_is_of_a_bmp() {
    let file = include_bytes!("../../../../../vendor/bmpsuite/q/rgb24png.bmp").to_vec();
    let master = SimpleMaster::from_bmp(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .expect("it is served");
    assert_eq!(master.remedy, Remedy::made_plain_first(BMP_INPUT));
}

#[test]
fn a_bmp_that_ends_in_its_header_is_corrupt() {
    let file = Bmp::plain((64, 4), 24, Vec::new()).file();
    for kept in 2..54 {
        let cut = file.get(..kept).expect("it is longer").to_vec();
        let refusal = SimpleMaster::from_bmp(cut, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
            .expect_err("it is refused");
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
#[case::gif(SimpleMaster::from_gif, saved_as(ODD, &odd_samples(3), &["gifsave"], "out.gif"))]
#[case::keyed_gif(SimpleMaster::from_gif, saved_with_alpha(&["gifsave"], "out.gif"))]
#[case::webp(SimpleMaster::from_webp, saved_as(ODD, &odd_samples(3), &["webpsave"], "out.webp"))]
#[case::webp_with_alpha(SimpleMaster::from_webp, saved_with_alpha(&["webpsave"], "out.webp"))]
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
    let remedy = told(
        open(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default()).expect("its header is whole"),
    );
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
    let refusal = open(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .expect_err("it is past the ceiling");
    assert!(
        refusal.to_string().starts_with(&format!(
            "limit exceeded: 20000\u{d7}14000 exceeds the whole-decode ceiling of 268435456 \
            pixels; masters this large must be pyramidal \u{2014} convert with: vips tiffsave \
            \"{input}[fail_on=warning]\" out.tif"
        )),
        "{refusal}"
    );
}

/// One side alone is past what the decoders take by themselves, and each way
/// round.
#[rstest]
#[case::bmp(bmp_of_rgb((LONG_SIDE, 1), &samples((LONG_SIDE.into(), 1), 3)))]
#[case::tall_bmp(bmp_of_rgb((1, LONG_SIDE), &samples((1, LONG_SIDE.into()), 3)))]
#[case::pnm(pnm_of_bytes((LONG_SIDE, 1), &samples((LONG_SIDE.into(), 1), 3)))]
#[case::tall_pnm(pnm_of_bytes((1, LONG_SIDE), &samples((1, LONG_SIDE.into()), 3)))]
fn a_long_side_is_no_reason_to_refuse(#[case] file: Vec<u8>) {
    let pixels = attempted(&file).expect("it is served");
    let (width, height) = (pixels.width(), pixels.height());
    assert_eq!(width.max(height), u32::from(LONG_SIDE));
    assert!(pixels.data() == samples((width, height), 3), "its samples");
}

#[test]
fn a_frame_past_the_ceiling_is_refused_though_its_screen_is_small() {
    let file = gif_header((2, 2), (0, 0), (20_000, 14_000));
    let refusal = attempted(&file).expect_err("it is too large");
    assert!(
        refusal
            .to_string()
            .starts_with("limit exceeded: 20000\u{d7}14000 exceeds the whole-decode ceiling"),
        "{refusal}"
    );
}

#[test]
fn a_gif_without_a_frame_is_refused_when_opened() {
    let file = b"GIF89a\x08\0\x06\0\0\0\0;;;";
    let refusal =
        SimpleMaster::from_gif(file.to_vec(), DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
            .expect_err("there is no picture");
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
        let refusal =
            SimpleMaster::from_webp(file.to_vec(), DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
                .expect_err("it is cut");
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
            "PNM decode: Height 4294967296 greater than max height 4294967295",
        ),
        (
            "P5 1 1 65536\n",
            "PNM decode: MAX value 65536 is not between 1 and 65535",
        ),
    ] {
        let err =
            SimpleMaster::from_pnm(file.into(), DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
                .expect_err("it is refused");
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

/// The [`samples`] of a picture as a PNG of 8 bits, or of 16, each its byte
/// twice, after `stating` what its colours are.
fn stating(
    (color, channels): (png::ColorType, u8),
    is_deep: bool,
    say: impl FnOnce(&mut png::Info<'_>),
) -> Vec<u8> {
    let stored = samples(SIZE, channels);
    let mut info = png::Info::with_size(SIZE.0, SIZE.1);
    info.color_type = color;
    info.bit_depth = if is_deep {
        png::BitDepth::Sixteen
    } else {
        png::BitDepth::Eight
    };
    say(&mut info);
    let data = if is_deep {
        stored.iter().flat_map(|each| [*each; 2]).collect()
    } else {
        stored
    };
    let mut file = Vec::new();
    png::Encoder::with_info(&mut file, info)
        .and_then(png::Encoder::write_header)
        .and_then(|mut writer| writer.write_image_data(&data))
        .expect("the picture encodes");
    file
}

/// The chromaticities of Adobe RGB, as a PNG states them.
fn of_adobe_rgb() -> png::SourceChromaticities {
    png::SourceChromaticities::new((0.3127, 0.3290), (0.64, 0.33), (0.21, 0.71), (0.15, 0.06))
}

#[rstest]
fn a_png_is_served_as_its_gamma_and_chromaticities_state(
    #[values((Rgb, 3), (Grayscale, 1))] kind: (png::ColorType, u8),
    #[values(false, true)] is_deep: bool,
) {
    let master = stating(kind, is_deep, |info| {
        info.source_gamma = Some(png::ScaledFloat::from_scaled(45_455));
        info.source_chromaticities = Some(of_adobe_rgb());
    });
    let stated = Statement::Gamma {
        gamma: 45_455,
        chromaticities: Some([
            (31_270, 32_900),
            (64_000, 33_000),
            (21_000, 71_000),
            (15_000, 6000),
        ]),
    };
    let model = if kind.0 == Grayscale {
        Model::Gray
    } else {
        Model::Rgb
    };
    let (profile, _) = stated.profile(model).expect("they are of colours");
    let twin = stating(kind, is_deep, |info| {
        info.icc_profile = Some(encoded(&profile).into());
    });
    let mut opened = SimpleMaster::from_png(master, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .expect("the master opens");
    assert_eq!(opened.colour(), Some("a gamma of 2.20"));
    let (right, most) = converted_by_vips(("in.png", &twin), model, is_deep);
    assert_near("by its gamma", &whole(&mut opened), &right, most);
    let mut other = SimpleMaster::from_png(twin, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .expect("the master opens");
    assert_near("by its profile", &whole(&mut other), &right, most);
}

/// What a PNG says first, by the order of the standard, is what is followed.
#[test]
fn a_png_is_followed_in_the_order_of_the_standard() {
    let gamma = |info: &mut png::Info<'_>| {
        info.source_gamma = Some(png::ScaledFloat::from_scaled(45_455));
    };
    let profile = |info: &mut png::Info<'_>| {
        info.icc_profile = Some(encoded(&ColorProfile::new_display_p3()).into());
    };
    let code_points = |info: &mut png::Info<'_>| {
        info.coding_independent_code_points = Some(png::CodingIndependentCodePoints {
            color_primaries: 9,
            transfer_function: 13,
            matrix_coefficients: 0,
            is_video_full_range_image: true,
        });
    };
    let named = |say: &dyn Fn(&mut png::Info<'_>)| {
        let file = stating((Rgb, 3), false, say);
        // The encoder writes no code points, and no gamma beside a profile.
        SimpleMaster::from_png(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
            .expect("the master opens")
            .colour()
            .map(str::to_owned)
    };
    assert_eq!(named(&|_| ()), None);
    assert_eq!(named(&gamma).as_deref(), Some("a gamma of 2.20"));
    assert_eq!(
        named(&|info| {
            gamma(info);
            info.srgb = Some(png::SrgbRenderingIntent::Perceptual);
        })
        .as_deref(),
        Some("sRGB")
    );
    assert_eq!(named(&profile).as_deref(), Some("Display P3"));
    let mut info = png::Info::with_size(1, 1);
    gamma(&mut info);
    info.gama_chunk = info.source_gamma;
    profile(&mut info);
    code_points(&mut info);
    let stated = statements_of_a_png(&info);
    assert!(
        matches!(
            stated.as_slice(),
            [
                Statement::CodePoints {
                    primaries: 9,
                    transfer: 13,
                    is_full_range: true
                },
                Statement::Profile(_),
                Statement::Gamma {
                    gamma: 45_455,
                    chromaticities: None
                },
            ]
        ),
        "{stated:?}"
    );
    // Code points of no colours say nothing, and the next is read.
    if let Some(chunk) = &mut info.coding_independent_code_points {
        chunk.color_primaries = 2;
    }
    let made = Engine::default().conversion(statements_of_a_png(&info), Model::Rgb, Depth::Eight);
    assert_eq!(made.followed(), Some("Display P3"));
}

/// `jpeg` with a segment of this `marker` and these contents after its start.
fn with_segment(jpeg: &[u8], marker: u8, contents: &[u8]) -> Vec<u8> {
    let length = u16::try_from(contents.len().saturating_add(2)).expect("it is short");
    let (start, rest) = jpeg.split_at(2);
    [
        start,
        &[0xFF, marker],
        &length.to_be_bytes(),
        contents,
        rest,
    ]
    .concat()
}

/// `jpeg` with this profile, in one segment.
fn with_profile(jpeg: &[u8], profile: &ColorProfile) -> Vec<u8> {
    let contents = [b"ICC_PROFILE\0\x01\x01", encoded(profile).as_slice()].concat();
    with_segment(jpeg, 0xE2, &contents)
}

/// A JPEG of colours that has no EXIF block, as the fixtures do.
fn without_exif() -> Vec<u8> {
    lossy((3, Samples::Rgb), F_1_1, BASELINE)
}

/// `jpeg` whose EXIF block says that it is Adobe RGB.
fn with_exif(jpeg: &[u8]) -> Vec<u8> {
    let contents = [b"Exif\0\0", exif_naming(*b"R03").as_slice()].concat();
    with_segment(jpeg, 0xE1, &contents)
}

/// The decoders of the two servers differ by themselves, so libvips converts
/// what this one makes of the same file without its EXIF block.
#[test]
fn a_jpeg_is_adobe_rgb_where_its_exif_block_says_so() {
    let file = without_exif();
    let plain = whole(&mut jpeg(&file));
    let profile = encoded(&ColorProfile::new_adobe_rgb());
    let mut info = png::Info::with_size(plain.width(), plain.height());
    info.color_type = Rgb;
    info.icc_profile = Some(profile.into());
    let mut twin = Vec::new();
    png::Encoder::with_info(&mut twin, info)
        .and_then(png::Encoder::write_header)
        .and_then(|mut writer| writer.write_image_data(plain.data()))
        .expect("the picture encodes");
    let (right, most) = converted_by_vips(("in.png", &twin), Model::Rgb, false);
    let mut master = jpeg(&with_exif(&file));
    assert_eq!(master.colour(), Some("Adobe RGB, by EXIF"));
    let made = whole(&mut master);
    assert_ne!(made, plain);
    assert_near("by its EXIF block", &made, &right, most);
}

#[test]
fn a_jpegs_profile_comes_before_its_exif_block() {
    let both = with_profile(&with_exif(&without_exif()), &ColorProfile::new_display_p3());
    assert_eq!(jpeg(&both).colour(), Some("Display P3"));
}

/// The copy of a PNG or of a JPEG has its profile, and is served as it is. A
/// copy has nothing else that says what the colours are, and lays alpha over
/// white in the colours that are stored.
#[test]
fn a_command_makes_a_copy_that_has_the_masters_profile() {
    let profile = ColorProfile::new_display_p3();
    assert_copied(
        "a JPEG in Display P3",
        SimpleMaster::from_jpeg,
        &with_profile(
            &said_to_be_rgb(&lossy((3, Samples::Rgb), F_1_1, BASELINE)),
            &profile,
        ),
    );
    for is_deep in [false, true] {
        let file = stating((Rgb, 3), is_deep, |info| {
            info.icc_profile = Some(encoded(&profile).into());
        });
        assert_copied("a PNG in Display P3", SimpleMaster::from_png, &file);
    }
    let in_words = remedy_of(outside_the_matrix("a plain master", PNG_INPUT));
    let with_alpha = stating((Rgba, 4), false, |info| {
        info.icc_profile = Some(encoded(&profile).into());
    });
    let by_gamma = stating((Rgb, 3), false, |info| {
        info.source_gamma = Some(png::ScaledFloat::from_scaled(45_455));
    });
    for file in [with_alpha, by_gamma] {
        let master = SimpleMaster::from_png(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
            .expect("the master opens");
        assert_eq!(told(master), in_words);
    }
    assert_eq!(
        told(jpeg(&with_exif(&without_exif()))),
        remedy_of(outside_the_matrix("a plain master", JPEG_INPUT))
    );
}

/// The colours are converted first, and alpha is laid over white after.
#[test]
fn alpha_is_laid_over_white_once_the_colours_are_converted() {
    let profile = || Some(encoded(&ColorProfile::new_adobe_rgb()).into());
    let with_alpha = stating((Rgba, 4), true, |info| info.icc_profile = profile());
    let colours: Vec<u8> = samples(SIZE, 4)
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|[red, green, blue, _]| [*red, *green, *blue])
        .collect();
    let opaque = {
        let mut info = png::Info::with_size(SIZE.0, SIZE.1);
        info.color_type = Rgb;
        info.bit_depth = png::BitDepth::Sixteen;
        info.icc_profile = profile();
        let data: Vec<u8> = colours.iter().flat_map(|each| [*each; 2]).collect();
        let mut file = Vec::new();
        png::Encoder::with_info(&mut file, info)
            .and_then(png::Encoder::write_header)
            .and_then(|mut writer| writer.write_image_data(&data))
            .expect("the picture encodes");
        file
    };
    let open = |file| {
        SimpleMaster::from_png(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
            .expect("the master opens")
    };
    let converted = whole(&mut open(opaque));
    let stored = samples(SIZE, 4);
    let alphas = stored.iter().skip(3).step_by(4);
    let pixels = converted.data().as_chunks::<3>().0.iter().zip(alphas);
    let data = pixels.flat_map(|([red, green, blue], alpha)| [*red, *green, *blue, *alpha]);
    let right = AlphaRaster::new(SIZE.0, SIZE.1, Layout::Rgb8, data.collect())
        .expect("it is whole")
        .flatten_over_white();
    assert_eq!(whole(&mut open(with_alpha)), right);
}

/// A profile that is no profile of inks leaves them as the decoder has them.
#[test]
fn inks_in_a_jpeg_with_no_profile_are_the_decoders_own() {
    for taken_for in [Samples::Cmyk, Samples::CmykAsYcck] {
        let file = lossy((4, taken_for), F_1_1, BASELINE);
        let own = JpegDecoder::new(ZCursor::new(file.as_slice()))
            .decode()
            .expect("the decoder converts them");
        assert_eq!(whole(&mut jpeg(&file)).data(), own);
    }
}

/// A BMP in the longest header, which says that its colours are of this `kind`
/// and that a profile of 4 bytes is where there is none.
fn bmp_without_its_profile(kind: [u8; 4]) -> Vec<u8> {
    let mut rest = [0; 84];
    let (_, stated) = rest.split_at_mut(16);
    *stated.first_chunk_mut().expect("it is longer") = kind;
    // Where it is, and its length, follow the intent.
    let (_, last) = rest.split_at_mut(72);
    *last.first_chunk_mut().expect("it is longer") = [0xFF, 0xFF, 0xFF, 0, 4, 0, 0, 0];
    Bmp {
        header: 124,
        ..Bmp::plain((64, 4), 24, rest.to_vec())
    }
    .file()
}

#[test]
fn a_bmp_whose_profile_is_not_in_it_is_corrupt() {
    let refusal = SimpleMaster::from_bmp(
        bmp_without_its_profile(*b"DEBM"),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect_err("it lacks its profile");
    assert_eq!(
        refusal.to_string(),
        "corrupt master: BMP headers: the profile that they say is in the file is not there"
    );
}

/// Where a BMP says that it has no profile, what it says of its place is
/// nothing.
#[test]
fn a_bmp_that_states_no_profile_is_not_looked_through_for_one() {
    let plain = Bmp::plain((64, 4), 24, Vec::new()).file();
    assert_eq!(
        attempted(&bmp_without_its_profile(*b"BGRs")).map_err(|err| err.to_string()),
        attempted(&plain).map_err(|err| err.to_string())
    );
}

#[test]
fn a_webp_whose_profile_is_longer_than_the_file_is_corrupt() {
    let mut profile = webp_chunk(*b"ICCP", b"");
    *profile
        .get_mut(4..)
        .and_then(<[u8]>::first_chunk_mut)
        .expect("a length") = 0x7FFF_FFFF_u32.to_le_bytes();
    let file = webp(&[
        webp_canvas(0x20, (512, 384)),
        webp_pixels().to_vec(),
        profile,
    ]);
    let refusal = SimpleMaster::from_webp(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .expect_err("it is not there");
    assert_eq!(
        refusal.to_string(),
        "corrupt master: WebP decode: Memory limit exceeded"
    );
}

/// The commands would lose the profile of a GIF, and lay the alpha of a WebP
/// over white before its colours are converted.
#[test]
fn a_kind_whose_colours_a_command_would_change_is_told_in_words() {
    let p3 = encoded(&ColorProfile::new_display_p3());
    let blocks: Vec<u8> = p3
        .chunks(255)
        .flat_map(|block| {
            let length = u8::try_from(block.len()).expect("255 at most");
            iter::once(length).chain(block.iter().copied())
        })
        .collect();
    let gif = gif_header((8, 6), (0, 0), (8, 6));
    let (screen, frame) = gif.split_at(19);
    let labelled = [screen, b"\x21\xFF\x0BICCRGBG1012", &blocks, b"\0", frame].concat();
    let of_webp = |flags| {
        webp(&[
            webp_canvas(flags, (512, 384)),
            webp_chunk(*b"ICCP", &p3),
            webp_pixels().to_vec(),
        ])
    };
    let remedy = |open: Open, file| {
        told(open(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default()).expect("it opens"))
    };
    assert_eq!(
        remedy(SimpleMaster::from_gif, labelled),
        Remedy::made_plain_first(GIF_INPUT)
    );
    assert_eq!(
        remedy(SimpleMaster::from_webp, of_webp(0x30)),
        Remedy::made_plain_first(WEBP_INPUT)
    );
    assert_eq!(
        remedy(SimpleMaster::from_webp, of_webp(0x20)),
        Remedy::commands(Commands::direct(WEBP_INPUT))
    );
}

/// The decoder counts the rows of a JPEG whose height is not in its header by
/// the longest side it is told of, so one of many samples to a row is refused
/// before any is made room for.
#[rstest]
#[case::colour(
    BASELINE,
    b"\x03\x01\x22\0\x02\x11\0\x03\x11\0",
    b"\x03\x01\0\x02\0\x03\0\0\x3F\0"
)]
#[case::colour_by_steps(
    BY_STEPS,
    b"\x03\x01\x11\0\x02\x11\0\x03\x11\0",
    b"\x03\x01\0\x02\0\x03\0\0\0\0"
)]
#[case::gray(BASELINE, b"\x01\x01\x11\0", b"\x01\x01\0\0\x3F\0")]
#[case::gray_by_steps(BY_STEPS, b"\x01\x01\x11\0", b"\x01\x01\0\0\0\0")]
fn a_wide_jpeg_with_no_height_in_its_header_is_refused_at_once(
    #[case] coding: u8,
    #[case] components: &[u8],
    #[case] scan: &[u8],
) {
    let length = |held: &[u8], before: usize| {
        let whole = held.len().saturating_add(before);
        u8::try_from(whole).expect("it is short")
    };
    let frame = [
        &[0xFF, coding, 0, length(components, 7), 8, 0, 0, 0xFF, 0xFF],
        components,
    ]
    .concat();
    let first = [&[0xFF, 0xDA, 0, length(scan, 2)], scan].concat();
    assert_eq!(
        opened(&header(&frame, &first)),
        Err(
            "unsupported master: a JPEG whose height is not in its header but after its image \
            data (DNL) \u{2014} export it again from its source"
                .to_owned()
        )
    );
}

/// `stored` as it is viewed where its file states the `orientation`, pixel by
/// pixel from the table of TIFF 6.0, page 36.
fn turned(stored: &Raster, orientation: u16) -> Raster {
    let across = |x: u32| stored.width().saturating_sub(x).saturating_sub(1);
    let down = |y: u32| stored.height().saturating_sub(y).saturating_sub(1);
    // Where a pixel of the viewed picture is in the stored one.
    let place = |x: u32, y: u32| match orientation {
        2 => (across(x), y),
        3 => (across(x), down(y)),
        4 => (x, down(y)),
        5 => (y, x),
        6 => (y, down(x)),
        7 => (across(y), down(x)),
        8 => (across(y), x),
        _ => (x, y),
    };
    let (width, height) = if orientation < 5 {
        (stored.width(), stored.height())
    } else {
        (stored.height(), stored.width())
    };
    let pixels = stored.data().as_chunks::<3>().0;
    let data = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let (column, row) = place(x, y);
            let index = usize::try_from(row.saturating_mul(stored.width()).saturating_add(column))
                .expect("it fits");
            *pixels.get(index).expect("it is in the picture")
        })
        .collect();
    Raster::new(width, height, Layout::Rgb8, data).expect("it is whole")
}

/// `jpeg` with an EXIF block that states the `orientation`.
fn turned_jpeg(jpeg: &[u8], orientation: u16) -> Vec<u8> {
    let contents = [b"Exif\0\0", exif_of(orientation).as_slice()].concat();
    with_segment(jpeg, 0xE1, &contents)
}

#[rstest]
fn a_jpeg_stored_turned_is_served_as_viewed(#[values(1, 2, 3, 4, 5, 6, 7, 8)] orientation: u16) {
    let plain = without_exif();
    let right = turned(&whole(&mut jpeg(&plain)), orientation);
    let made = answered(&turned_jpeg(&plain, orientation), "full/max/0/default.png");
    assert_near("a JPEG", &made, &right, 2);
}

/// The copy that a command makes of a JPEG states the orientation as a TIFF
/// does.
#[test]
fn a_pyramid_of_a_turned_jpeg_keeps_the_way_up() {
    let file = turned_jpeg(&without_exif(), 6);
    let Commands {
        input,
        in_order,
        output,
        windows: _,
    } = Preparation::of(JPEG_INPUT).pyramid();
    let copy = run((input, &file), &in_order, output).expect("libvips makes it");
    let full = "full/max/0/default.png";
    assert_near(
        "the copy",
        &answered(&copy, full),
        &answered(&file, full),
        2,
    );
}
