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
            Held, advice_of, after_the_words, answered, assert_near, converted_by_vips, exif_of,
            nonzero, remedied, remedy_of, run, sample_at, whole,
        },
    },
    colour::tests::{encoded, exif_naming},
    encode::encode,
    grammar::Format,
    image::Picture,
};

/// What opens a plain JPEG or a PNG, under a ceiling on its pixels.
type Open = fn(Vec<u8>, NonZeroU64, &Engine) -> Result<SimpleMaster, CodecError>;

#[rstest]
#[case::png(Format::Png, SimpleMaster::from_png, "in.png")]
#[case::jpeg(Format::Jpg, SimpleMaster::from_jpeg, "in.jpg")]
fn a_large_master_is_advised_to_become_a_pyramid(
    #[case] format: Format,
    #[case] open: Open,
    #[case] input: &str,
) {
    let samples = samples((2001, 2000), 3);
    let raster = Raster::new(2001, 2000, Layout::Rgb8, samples).expect("it is whole");
    let bytes = encode(&Picture::Opaque(raster), format).expect("the raster encodes");
    let mut master = open(bytes.clone(), DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .expect("the master opens");
    let advice = advice_of(&master);
    assert_eq!(
        advice.to_string(),
        format!(
            "untiled 2001\u{d7}2000 master decodes whole on every request \u{2014} convert \
            with: vips tiffsave \"{input}[fail_on=warning]\" out.tif --tile --pyramid --compression deflate"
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
        open_master(io::Cursor::new(file), ceiling, &Engine::default())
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
