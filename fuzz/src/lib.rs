// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What the nine `master_*` targets share: one decoder boundary each, where
//! hostile bytes may be rejected, never panic. A master that opens is served
//! through the full pipeline (decode → resize → mirror → rotate → quality →
//! encode).
//!
//! Bytes of a kind that another target is for are passed over before anything
//! decodes them, so each search spends its time, and grows its corpus, on its
//! own decoder alone.
//!
//! The input is a master, and its last eight bytes are also the request made
//! of it. A JP2 file holds them in a `free` box at its end; a master of any
//! other kind is read the same with eight bytes after it.
//! Of a master of several pages, the byte before those is the page.

use core::num::NonZero;
use std::io::Cursor;

use iiif_core::{
    codec::{
        CodecError, DEFAULT_MAX_DECODE_PIXELS, Master, MasterKind, count_pages, kind_by_signature,
        open_master, open_page,
    },
    colour::Engine,
    encode::JpegQuality,
    eval::evaluate,
    grammar::{Format, ImageRequest, Quality, Region, Rotation, Size, SizeKind},
    info::Limits,
    pipeline::execute,
};

/// The most pixels a master without tiles may have. Such a master is decoded
/// whole, or in strips each of which may be the whole of it, so its cost is its
/// size by design, and the server's own ceiling for it is by default sixteen
/// times this one or more. The harness's own limit, so that one input stays
/// quick.
///
/// A master with tiles has no such limit. Its cost is meant to follow what is
/// asked of it, which [`MAX_SIDE`] bounds, so a small file that declares a huge
/// picture and is slow to serve is a fault to find.
const MAX_PIXELS: u64 = 16_000_000;

/// The longest side of an output. The harness's own limit, so that every
/// output stays small.
const MAX_SIDE: NonZero<u32> = NonZero::<u32>::MIN.saturating_add(255);

/// The targets, each for the kinds of master that one decoder reads. Its display
/// is its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
#[strum(prefix = "master_", serialize_all = "snake_case")]
#[non_exhaustive]
pub enum Target {
    /// TIFF.
    Tiff,
    /// JPEG 2000: JP2, JPH and both bare codestreams.
    Jpeg2000,
    /// JPEG.
    Jpeg,
    /// PNG.
    Png,
    /// GIF.
    Gif,
    /// WebP.
    Webp,
    /// BMP.
    Bmp,
    /// PGM and PPM.
    Pnm,
    /// JPEG XL.
    Jxl,
}

impl Target {
    /// The target that a `kind` of master is for. A kind added to `iiif-core`
    /// does not compile here until it has one.
    const fn of(kind: MasterKind) -> Self {
        match kind {
            MasterKind::Tiff => Self::Tiff,
            MasterKind::Jp2
            | MasterKind::Jph
            | MasterKind::Jpeg2000Codestream
            | MasterKind::Htj2kCodestream => Self::Jpeg2000,
            MasterKind::Jpeg => Self::Jpeg,
            MasterKind::Png => Self::Png,
            MasterKind::Gif => Self::Gif,
            MasterKind::Webp => Self::Webp,
            MasterKind::Bmp => Self::Bmp,
            MasterKind::Pnm => Self::Pnm,
            MasterKind::JpegXl => Self::Jxl,
        }
    }
}

/// What became of an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// It is of a kind that another target is for, or of none, and no decoder
    /// saw it.
    PassedOver,
    /// It is too short to hold a request, or the decoder or the pipeline refused
    /// it.
    Refused,
    /// It has no tiles and more pixels than are decoded whole here, and was
    /// opened and not decoded.
    TooLarge,
    /// An answer was made of it.
    Served,
}

/// Serve the master and the request that `data` is, where the master is of a
/// kind that `target` is for.
///
/// # Panics
///
/// The decoder or the pipeline does, or a page that was counted is not there:
/// each is a fault the search is for.
#[inline]
pub fn serve(target: Target, data: &[u8]) -> Outcome {
    let Some(&[place, request @ ..]) = data.last_chunk::<9>() else {
        return Outcome::Refused;
    };
    let mut file = Cursor::new(data.to_vec());
    let kind = kind_by_signature(&mut file).ok().flatten();
    if kind.map(Target::of) != Some(target) {
        return Outcome::PassedOver;
    }
    let opened = open(file, place);
    assert!(
        !matches!(opened, Err(CodecError::NoSuchPage)),
        "a page that was counted is not there"
    );
    let Ok(mut master) = opened else {
        return Outcome::Refused;
    };
    let (width, height) = master.dimensions();
    let area = NonZero::<u64>::from(width).saturating_mul(height.into());
    if master.describe().tiles.is_empty() && area.get() > MAX_PIXELS {
        return Outcome::TooLarge;
    }
    let limits = Limits::new(MAX_SIDE, MAX_SIDE, NonZero::<u64>::MAX);
    let asked = request_of(request, (width, height));
    let Ok(plan) = evaluate(&asked, width, height, master.layout(), limits) else {
        return Outcome::Refused;
    };
    // The byte also says how wide a region is; what is no quality is the default.
    let [_, _, across, ..] = request;
    let jpeg_quality = JpegQuality::new(across).unwrap_or(JpegQuality::DEFAULT);
    match execute(master.as_mut(), &plan, jpeg_quality) {
        Ok(_) => Outcome::Served,
        Err(_) => Outcome::Refused,
    }
}

/// The master that `file` is, or where it has several pages the one that
/// `place` says: 0 is the first, and past the last they start again.
///
/// # Errors
///
/// It is refused, or a page that was counted is not there.
fn open(mut file: Cursor<Vec<u8>>, place: u8) -> Result<Box<dyn Master>, CodecError> {
    let engine = Engine::default();
    match count_pages(&mut file) {
        Ok(count) if count > NonZero::<u32>::MIN => {
            let page = NonZero::<u32>::MIN.saturating_add(u32::from(place) % count);
            open_page(file, page, &engine)
        }
        _ => open_master(file, DEFAULT_MAX_DECODE_PIXELS, &engine),
    }
}

/// The request that eight bytes make of a master of this `width` and `height`.
///
/// Six are lengths: the corner of a region, its width and its height, and the
/// two sides of a size. Two are fields, from the lowest bit: the kind of size,
/// the `^` flag and the rotation, then the kind of region, the mirroring, the
/// quality and the format.
fn request_of(
    [x, y, across, down, wide, high, resizing, output]: [u8; 8],
    (width, height): (NonZero<u32>, NonZero<u32>),
) -> ImageRequest {
    // A corner is 0 to 255 parts of a side in 256, and a length 1 to 256.
    let parts = |byte: u8| u32::from(byte).saturating_add(1);
    let pixels = |side: NonZero<u32>, share: u32| side.get().saturating_mul(share) / 256;
    let percent = |share: u32| f64::from(share) * 100.0_f64 / 256.0_f64;
    let region = match output & 3 {
        0 => Region::Full,
        1 => Region::Square,
        2 => Region::Pixels {
            x: pixels(width, x.into()),
            y: pixels(height, y.into()),
            width: pixels(width, parts(across)).max(1),
            height: pixels(height, parts(down)).max(1),
        },
        _ => Region::Percent {
            x: percent(x.into()),
            y: percent(y.into()),
            width: percent(parts(across)),
            height: percent(parts(down)),
        },
    };
    let kind = match resizing & 7 {
        0 => SizeKind::Width(parts(wide)),
        1 => SizeKind::Height(parts(high)),
        2 => SizeKind::Percent(parts(wide).into()),
        3 => SizeKind::WidthHeight(parts(wide), parts(high)),
        4 => SizeKind::Confined(parts(wide), parts(high)),
        _ => SizeKind::Max,
    };
    // The grammar takes a percentage over 100 with the `^` flag alone.
    let enlarges = matches!(kind, SizeKind::Percent(share) if share > 100.0_f64);
    let size = Size::new(resizing & 8 != 0 || enlarges, kind);
    let sixteenths = f64::from(resizing >> 4_u32);
    let rotation = Rotation::new(output & 4 != 0, sixteenths * 22.5_f64);
    let quality = match (output >> 3_u32) & 3 {
        0 => Quality::Default,
        1 => Quality::Color,
        2 => Quality::Gray,
        _ => Quality::Bitonal,
    };
    let format = match output >> 5_u32 {
        0 => Format::Jpg,
        1 => Format::Tif,
        2 => Format::Png,
        3 => Format::Gif,
        4 => Format::Jp2,
        5 => Format::Pdf,
        _ => Format::Webp,
    };
    ImageRequest::new(region, size, rotation, quality, format)
}

#[cfg(test)]
mod tests {
    extern crate alloc;

    use alloc::collections::BTreeSet;
    use std::fs;

    use iiif_harness::repository;

    use super::*;

    /// The request of eight bytes, of a master of 1000 by 300 pixels.
    fn made(bytes: [u8; 8]) -> ImageRequest {
        let side = |pixels| NonZero::new(pixels).expect("it is not zero");
        request_of(bytes, (side(1000), side(300)))
    }

    #[test]
    fn a_request_is_made_of_each_field_of_its_bytes() {
        let plain = made([0; 8]);
        assert_eq!(
            plain,
            ImageRequest::new(
                Region::Full,
                Size::new(false, SizeKind::Width(1)),
                Rotation::new(false, 0.0),
                Quality::Default,
                Format::Jpg,
            )
        );

        for (output, region) in [
            (1, Region::Square),
            (
                2,
                Region::Pixels {
                    x: 250,
                    y: 37,
                    width: 500,
                    height: 300,
                },
            ),
            (
                3,
                Region::Percent {
                    x: 25.0_f64,
                    y: 12.5_f64,
                    width: 50.0_f64,
                    height: 100.0_f64,
                },
            ),
        ] {
            let request = made([64, 32, 127, 255, 0, 0, 0, output]);
            let mut expected = plain;
            expected.region = region;
            assert_eq!(request, expected, "{output}");
        }

        for (wide, resizing, upscale, kind) in [
            (19, 0, false, SizeKind::Width(20)),
            (19, 1, false, SizeKind::Height(40)),
            (99, 2, false, SizeKind::Percent(100.0)),
            (100, 2, true, SizeKind::Percent(101.0)),
            (19, 3, false, SizeKind::WidthHeight(20, 40)),
            (19, 4, false, SizeKind::Confined(20, 40)),
            (19, 5, false, SizeKind::Max),
            (19, 6, false, SizeKind::Max),
            (19, 7, false, SizeKind::Max),
            (19, 8, true, SizeKind::Width(20)),
            (19, 10, true, SizeKind::Percent(20.0)),
            (19, 15, true, SizeKind::Max),
        ] {
            let request = made([0, 0, 0, 0, wide, 39, resizing, 0]);
            let size = Size::new(upscale, kind);
            let mut expected = plain;
            expected.size = size;
            assert_eq!(request, expected, "{wide} {resizing}");
        }

        for (sixteenths, degrees) in (0_u8..16).zip([
            0.0_f64, 22.5_f64, 45.0_f64, 67.5_f64, 90.0_f64, 112.5_f64, 135.0_f64, 157.5_f64,
            180.0_f64, 202.5_f64, 225.0_f64, 247.5_f64, 270.0_f64, 292.5_f64, 315.0_f64, 337.5_f64,
        ]) {
            for (output, mirror) in [(0, false), (4, true)] {
                let request = made([0, 0, 0, 0, 0, 0, sixteenths << 4_u32, output]);
                let rotation = Rotation::new(mirror, degrees);
                let mut expected = plain;
                expected.rotation = rotation;
                assert_eq!(request, expected, "{degrees}");
            }
        }

        for (field, quality) in [
            (1_u8, Quality::Color),
            (2, Quality::Gray),
            (3, Quality::Bitonal),
        ] {
            let request = made([0, 0, 0, 0, 0, 0, 0, field << 3_u32]);
            let mut expected = plain;
            expected.quality = quality;
            assert_eq!(request, expected, "{field}");
        }

        for (field, format) in [
            (1_u8, Format::Tif),
            (2, Format::Png),
            (3, Format::Gif),
            (4, Format::Jp2),
            (5, Format::Pdf),
            (6, Format::Webp),
            (7, Format::Webp),
        ] {
            let request = made([0, 0, 0, 0, 0, 0, 0, field << 5_u32]);
            let mut expected = plain;
            expected.format = format;
            assert_eq!(request, expected, "{field}");
        }
    }

    #[test]
    fn a_region_in_pixels_is_never_without_one() {
        let least = NonZero::<u32>::MIN;
        assert_eq!(
            request_of([0, 0, 0, 0, 0, 0, 0, 2], (least, least)).region,
            Region::Pixels {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            }
        );
    }

    #[test]
    fn every_seed_is_in_the_corpus_of_its_target() {
        let corpus = fs::read_dir(repository("fuzz/corpus")).expect("the corpus is committed");
        let (mut directories, mut judged) = (BTreeSet::new(), BTreeSet::new());
        for listed in corpus {
            let directory = listed.expect("it is listed");
            let name = directory.file_name().to_string_lossy().into_owned();
            if !name.starts_with("master_") {
                continue;
            }
            for seed in fs::read_dir(directory.path()).expect("it is a directory") {
                let path = seed.expect("it is listed").path();
                let mut file = fs::File::open(&path).expect("the seed is there");
                let kind = kind_by_signature(&mut file).expect("it is read");
                if let Some(target) = kind.map(Target::of) {
                    assert_eq!(target.to_string(), name, "{}", path.display());
                    judged.insert(name.clone());
                }
            }
            directories.insert(name);
        }
        assert_eq!(judged, directories, "each has a seed of its own kind");
        assert_eq!(directories.len(), 9, "{directories:?}");
    }

    #[test]
    fn a_seed_of_another_target_is_passed_over() {
        let path = repository("fuzz/corpus/master_png/request_pct_up_wh_0_color_png.png");
        let seed = fs::read(path).expect("the seed is committed");
        assert_eq!(serve(Target::Png, &seed), Outcome::Served);
        assert_eq!(serve(Target::Jpeg, &seed), Outcome::PassedOver);
        // One of no kind is no target's.
        assert_eq!(serve(Target::Tiff, b"of no kind"), Outcome::PassedOver);
    }

    #[test]
    fn an_input_that_cannot_be_served_is_refused() {
        // Too short to hold a request, and a signature with no picture after it.
        for input in [b"\x89PNG".as_slice(), b"\x89PNG and no picture"] {
            assert_eq!(serve(Target::Png, input), Outcome::Refused);
        }
    }

    #[test]
    fn a_master_without_tiles_over_the_limit_is_not_decoded() {
        // Neither holds a sample, so the one that is decoded is refused.
        for (header, outcome) in [
            ("P5 4000 4000 255\n", Outcome::Refused),
            ("P5 4001 4000 255\n", Outcome::TooLarge),
        ] {
            let input = [header.as_bytes(), &[0; 9]].concat();
            assert_eq!(serve(Target::Pnm, &input), outcome, "{header}");
        }
        // One with tiles has no limit: this is 65536 by 32768 pixels in one.
        let path = repository("fuzz/corpus/master_jpeg2000/one_tile_65536x32768.j2c");
        let tiled = fs::read(path).expect("the seed is committed");
        assert_eq!(serve(Target::Jpeg2000, &tiled), Outcome::Served);
    }

    #[test]
    fn the_page_of_a_master_of_several_is_the_one_its_byte_says() {
        let path = repository("tests/fixtures/two_pages.tif");
        let file = fs::read(path).expect("the fixture is committed");
        for (place, sides) in [(0, (384, 256)), (1, (256, 320)), (2, (384, 256))] {
            let master = open(Cursor::new(file.clone()), place).expect("the page opens");
            let (width, height) = master.dimensions();
            assert_eq!((width.get(), height.get()), sides, "{place}");
        }
    }
}
