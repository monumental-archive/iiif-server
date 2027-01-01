// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! `bmpsuite`, Jason Summers's test files of every kind of BMP.
//!
//! They are committed under `vendor/bmpsuite/`, but for one, which is read from
//! the archive they are published in.
//!
//! What the suite says of a file is its directory: `g` is good, `b` is bad, and
//! one of `q`, which it calls questionable, or of `x`, a related format, is what
//! its page says of it. The suite's own reference picture judges the samples of
//! a sound file, as they are stored, and libvips those of one that has none.

use core::mem;
use std::{fs, io, path::Path, process::Command};

use iiif_core::codec::simple::{stored_samples_of_a_bmp, stored_samples_of_a_png};
use tempfile::TempDir;

use crate::{
    Run,
    audit::Findings,
    bytes,
    fetched::fetch,
    repository, suite,
    suite::{Call, Refusal, Served},
    vote::{Stop, samples_apart},
};

/// Where the committed files are.
const COMMITTED: &str = "vendor/bmpsuite";

/// Where the suite is published.
const ARCHIVE: &str = "https://entropymine.com/jason/bmpsuite/releases/bmpsuite-2.8.zip";

/// The hash of that archive, as `vendor/bmpsuite/PINNED.toml` has it.
const SHA256: &str = "f1b1f18c4f310b76bf317378e64f25b84f875a3d0976fab33ff10befdb35d13f";

/// The directory that the archive holds the suite in.
const IN_ARCHIVE: &str = "bmpsuite-2.8";

/// The file that is not committed: its profile says "(c) 1998 Adobe Systems
/// Inc.", and states no terms. That profile exchanges red and green, and so do
/// the samples that are stored.
const EXCHANGED: &str = "q/rgb24prof2.bmp";

/// The file whose picture in the suite is not made from it. The page shows the
/// 8-bit picture that it was made from, and its samples of 10 and 11 bits, scaled
/// to 8 and rounded, are 1 from that in some places.
const OF_ITS_SOURCE: &str = "q/rgb32-111110.bmp";

/// The files of `b` that are sound. The page says of them that the "density
/// (pixels per meter) suggests the image is much larger in one dimension than
/// the other". That is the size to print it at, which no image request reads.
const SOUND_THOUGH_BAD: [&str; 2] = ["b/baddens1.bmp", "b/baddens2.bmp"];

/// The good files, each with its reference picture.
const GOOD: [(&str, &str); 27] = [
    ("g/pal1.bmp", "pal1.png"),
    ("g/pal1bg.bmp", "pal1bg.png"),
    ("g/pal1wb.bmp", "pal1.png"),
    ("g/pal4.bmp", "pal4.png"),
    ("g/pal4gs.bmp", "pal4gs.png"),
    ("g/pal4rle.bmp", "pal4.png"),
    ("g/pal8-0.bmp", "pal8.png"),
    ("g/pal8.bmp", "pal8.png"),
    ("g/pal8gs.bmp", "pal8gs.png"),
    // The other reference is the picture stretched to square pixels.
    ("g/pal8nonsquare.bmp", "pal8nonsquare-e.png"),
    ("g/pal8os2.bmp", "pal8.png"),
    ("g/pal8rle.bmp", "pal8.png"),
    ("g/pal8topdown.bmp", "pal8.png"),
    ("g/pal8v4.bmp", "pal8.png"),
    ("g/pal8v5.bmp", "pal8.png"),
    ("g/pal8w124.bmp", "pal8w124.png"),
    ("g/pal8w125.bmp", "pal8w125.png"),
    ("g/pal8w126.bmp", "pal8w126.png"),
    ("g/rgb16-565.bmp", "rgb16-565.png"),
    ("g/rgb16-565pal.bmp", "rgb16-565.png"),
    ("g/rgb16.bmp", "rgb16.png"),
    ("g/rgb16bfdef.bmp", "rgb16.png"),
    ("g/rgb24.bmp", "rgb24.png"),
    ("g/rgb24pal.bmp", "rgb24.png"),
    ("g/rgb32.bmp", "rgb24.png"),
    ("g/rgb32bf.bmp", "rgb24.png"),
    ("g/rgb32bfdef.bmp", "rgb24.png"),
];

/// The questionable files and the one of a related format, each with its
/// reference picture and the words of the suite's page that it is read by.
///
/// The page calls none of them invalid and has a reference for each, so all are
/// sound. Where it allows several pictures, the one here is of a reader that
/// gives a skipped pixel the first colour of the palette, and no meaning to bits
/// that the file does not call alpha.
const READINGS: [(&str, &str, &str); 44] = [
    (
        "q/pal1huffmsb.bmp",
        "pal1.png",
        "An attempt to make a BMP file with Huffman 1D compression",
    ),
    (
        "q/pal1p1.bmp",
        "pal1p1.png",
        "it would be silly for a viewer not to support a size of 1",
    ),
    ("q/pal2.bmp", "pal2.png", "2 is legal on Windows CE"),
    (
        "q/pal2color.bmp",
        "pal2color.png",
        "Same as pal2.bmp, but with a color palette",
    ),
    (
        "q/pal4rlecut.bmp",
        "pal4rlecut-0.png",
        "to skip over some pixels",
    ),
    (
        "q/pal4rletrns.bmp",
        "pal4rletrns-0.png",
        "others assign them palette color 0",
    ),
    ("q/pal8offs.bmp", "pal8.png", "This is probably valid"),
    (
        "q/pal8os2-hs.bmp",
        "pal8.png",
        "This should cause no problems",
    ),
    (
        "q/pal8os2-sz.bmp",
        "pal8.png",
        "BMP decoders usually ignore this field",
    ),
    (
        "q/pal8os2sp.bmp",
        "pal8.png",
        "such files have been seen in the wild",
    ),
    (
        "q/pal8os2v2-16.bmp",
        "pal8.png",
        "whose header has only 16 bytes, instead of the full 64",
    ),
    (
        "q/pal8os2v2-40sz.bmp",
        "pal8.png",
        "cannot be distinguished from a Windows BMPv3 file",
    ),
    (
        "q/pal8os2v2-sz.bmp",
        "pal8.png",
        "the size field is set to the size of the headers",
    ),
    ("q/pal8os2v2.bmp", "pal8.png", "An OS/2v2 bitmap"),
    (
        "q/pal8oversizepal.bmp",
        "pal8.png",
        "An 8-bit image with 300 palette colors",
    ),
    (
        "q/pal8rlecut.bmp",
        "pal8rlecut-0.png",
        "8-bit version of q/pal4rlecut.bmp",
    ),
    (
        "q/pal8rletrns.bmp",
        "pal8rletrns-0.png",
        "8-bit version of q/pal4rletrns.bmp",
    ),
    (
        "q/rgb16-231.bmp",
        "rgb16-231.png",
        "Most viewers do support this image",
    ),
    (
        "q/rgb16-3103.bmp",
        "rgb16-3103.png",
        "Similar to q/rgb16-231.bmp",
    ),
    (
        "q/rgb16faketrns.bmp",
        "rgb16.png",
        "some of the unused bits are set to 1",
    ),
    (
        "q/rgb24jpeg.bmp",
        "rgb24.jpg",
        "BMP files with embedded JPEG and PNG images",
    ),
    (
        "q/rgb24largepal.bmp",
        "rgb24.png",
        "the documentation does not mention a size limit",
    ),
    (
        "q/rgb24lprof.bmp",
        "rgb24.png",
        "Supporting linked profiles may be a bad idea",
    ),
    (
        "q/rgb24png.bmp",
        "rgb24.png",
        "BMP files with embedded JPEG and PNG images",
    ),
    (
        "q/rgb24prof.bmp",
        "rgb24.png",
        "a BMP file with an embedded color profile",
    ),
    (
        EXCHANGED,
        "rgb24.png",
        "It has the red and green channels swapped",
    ),
    (
        "q/rgb24rle24.bmp",
        "pal8.png",
        "An OS/2v2 bitmap with RLE24 compression",
    ),
    (
        "q/rgb32-111110.bmp",
        "rgb24.png",
        "As far as I know, this is valid",
    ),
    (
        "q/rgb32-7187.bmp",
        "rgb32-7187.png",
        "7 bits for red, 18 for green, and 7 for blue",
    ),
    (
        "q/rgb32-xbgr.bmp",
        "rgb24.png",
        "they use the highest available bits",
    ),
    (
        "q/rgb32fakealpha.bmp",
        "rgb24.png",
        "the unused bits are set to something other than 0",
    ),
    (
        "q/rgb32h52.bmp",
        "rgb24.png",
        "This is an uncommon version of BMP",
    ),
    (
        "q/rgba16-1924.bmp",
        "rgba16-1924.png",
        "Similar to q/rgba16-4444.bmp",
    ),
    (
        "q/rgba16-4444.bmp",
        "rgba16-4444.png",
        "I can\u{2019}t find anything that suggests it isn\u{2019}t",
    ),
    (
        "q/rgba16-5551.bmp",
        "rgba16-5551.png",
        "Similar to q/rgba16-4444.bmp",
    ),
    (
        "q/rgba32-1.bmp",
        "rgba32.png",
        "A BMP with an alpha channel",
    ),
    (
        "q/rgba32-1010102.bmp",
        "rgba32-1010102.png",
        "10 bits for red, 10 for green, 10 for blue",
    ),
    (
        "q/rgba32-2.bmp",
        "rgba32.png",
        "with the color channels in an unusual order",
    ),
    (
        "q/rgba32-61754.bmp",
        "rgba32-61754.png",
        "6 bits for red, 17 for green, 5 for blue",
    ),
    (
        "q/rgba32-81284.bmp",
        "rgba32-81284.png",
        "8 bits for red, 12 for green, 8 for blue",
    ),
    (
        "q/rgba32abf.bmp",
        "rgba32.png",
        "Supposedly, this was used on Windows CE",
    ),
    (
        "q/rgba32h56.bmp",
        "rgba32.png",
        "This is an uncommon version of BMP",
    ),
    (
        "q/rgba64.bmp",
        "rgba32.png",
        "a high dynamic range format supported by some Microsoft software",
    ),
    (
        "x/ba-bm.bmp",
        "pal8.png",
        "This image uses the OS/2v2 \u{201C}Bitmap Array\u{201D}",
    ),
];

/// The row of iiif-server#423 for the kinds that `zune-bmp` does not read.
const UNREAD: &str = "the kinds of bmpsuite that zune-bmp 0.5.3 does not read";

/// The sound files that are refused until a release of `zune-bmp` reads them.
const REFUSALS: [Refusal; 5] = [
    Refusal::upstream("q/pal1huffmsb.bmp", UNREAD),
    Refusal::upstream("q/rgb24rle24.bmp", UNREAD),
    Refusal::upstream("q/rgba32abf.bmp", UNREAD),
    Refusal::upstream("q/rgba64.bmp", UNREAD),
    Refusal::upstream("x/ba-bm.bmp", UNREAD),
];

/// Hold the committed files to what the suite says of each.
///
/// # Errors
///
/// A file cannot be read, or libvips cannot be asked.
#[inline]
pub fn check(run: Run<'_>) -> Result<Findings, String> {
    let judge = |served: Served<'_>| judge(run, served);
    suite::check(&repository(COMMITTED), call, judge, &REFUSALS)
}

/// Hold the file that is not committed to the same, as the suite is published.
///
/// # Errors
///
/// The archive cannot be fetched or opened, or as [`check`].
#[inline]
pub fn check_uncommitted(run: Run<'_>) -> Result<Findings, String> {
    let scratch = TempDir::new().map_err(|err| err.to_string())?;
    let archive = scratch.path().join("archive.zip");
    let failed = |err: io::Error| format!("{EXCHANGED}: {err}");
    fs::write(&archive, fetch(run, ARCHIVE, SHA256)?).map_err(failed)?;
    bytes(
        run,
        Command::new("uv")
            .args(["run", "--no-project", "python", "-m", "zipfile", "-e"])
            .arg(&archive)
            .arg(scratch.path()),
    )?;
    let held = scratch.path().join("held");
    let file = held.join(EXCHANGED);
    fs::create_dir_all(file.parent().unwrap_or(&held)).map_err(failed)?;
    fs::copy(scratch.path().join(IN_ARCHIVE).join(EXCHANGED), &file).map_err(failed)?;
    let judge = |served: Served<'_>| judge(run, served);
    suite::check(&held, call, judge, &[])
}

/// What the suite says of its file `name`.
fn call(name: &str) -> Option<Call> {
    if Path::new(name).extension()? != "bmp" {
        None
    } else if name.starts_with("b/") && !SOUND_THOUGH_BAD.contains(&name) {
        Some(Call::Broken)
    } else {
        Some(Call::Sound)
    }
}

/// The reference picture of the file at `path`.
fn reference_of(path: &Path) -> Option<&'static str> {
    let good = GOOD.iter().copied();
    let questionable = READINGS
        .iter()
        .map(|&(name, reference, _)| (name, reference));
    good.chain(questionable)
        .find_map(|(name, reference)| path.ends_with(name).then_some(reference))
}

/// Red, green, blue and alpha of each of so many `pixels`, whichever of them
/// `samples` have. A pixel that is not seen at all has no colour.
fn pixels_of(samples: &[u8], pixels: usize) -> Vec<[u8; 4]> {
    let channels = samples.len().checked_div(pixels).unwrap_or_default().max(1);
    samples
        .chunks(channels)
        .map(|pixel| match *pixel {
            [.., 0] if channels.is_multiple_of(2) => [0; 4],
            [gray] => [gray, gray, gray, u8::MAX],
            [gray, alpha] => [gray, gray, gray, alpha],
            [red, green, blue] => [red, green, blue, u8::MAX],
            [red, green, blue, alpha, ..] => [red, green, blue, alpha],
            [] => [0; 4],
        })
        .collect()
}

/// The byte nearest to a sample of 16 bits.
fn rounded(sample: [u8; 2]) -> u8 {
    let nearest = u32::from(u16::from_be_bytes(sample))
        .saturating_add(128)
        .div_euclid(257);
    u8::try_from(nearest).unwrap_or(u8::MAX)
}

/// How the stored samples of a sound file differ from its reference picture.
fn judge(run: Run<'_>, served: Served<'_>) -> Result<Option<String>, Stop> {
    let broken = |err: String| Stop::Broken(err);
    let samples = stored_samples_of_a_bmp(served.bytes).map_err(|err| broken(err.to_string()))?;
    if SOUND_THOUGH_BAD
        .iter()
        .any(|name| served.path.ends_with(name))
    {
        return samples_apart(run, served.path, &samples);
    }
    let name = reference_of(served.path)
        .ok_or_else(|| broken("it has no reference picture here".to_owned()))?;
    let reference = repository(COMMITTED).join("html").join(name);
    if reference.extension().is_some_and(|kind| kind == "jpg") {
        return samples_apart(run, &reference, &samples);
    }
    let png = fs::read(&reference).map_err(|err| broken(err.to_string()))?;
    let stored = stored_samples_of_a_png(&png).map_err(|err| broken(err.to_string()))?;
    // Some references have 16 bits to a sample, which the byte before the colour
    // type says.
    let expected = if png.get(24) == Some(&16) {
        let (pairs, _) = stored.as_chunks();
        pairs.iter().copied().map(rounded).collect()
    } else {
        stored
    };

    let (width, height) = (served.picture.width(), served.picture.height());
    let count = usize::try_from(width.saturating_mul(height)).unwrap_or(usize::MAX);
    let (mut ours, theirs) = (pixels_of(&samples, count), pixels_of(&expected, count));
    if served.path.ends_with(EXCHANGED) {
        for [red, green, ..] in &mut ours {
            mem::swap(red, green);
        }
    }
    if ours.len() != theirs.len() {
        return Ok(Some(format!("it is not of the size of {name}")));
    }
    let allowed = u8::from(served.path.ends_with(OF_ITS_SOURCE));
    let apart = |(here, there): (&u8, &u8)| here.abs_diff(*there) > allowed;
    Ok(ours
        .iter()
        .zip(&theirs)
        .enumerate()
        .find(|(_, (here, there))| here.iter().zip(*there).any(apart))
        .map(|(at, (here, there))| format!("pixel {at} is {here:?} here, {there:?} in {name}")))
}

#[cfg(test)]
mod tests {
    use iiif_core::image::{Layout, Raster};

    use super::*;
    use crate::{failed, line, output, printed};

    /// What a reader sees of `html`: its text, with one space between words.
    fn seen(html: &str) -> String {
        let text: String = html
            .split('<')
            .map(|part| part.split_once('>').map_or(part, |(_, text)| text))
            .collect();
        text.replace("&ldquo;", "\u{201C}")
            .replace("&rdquo;", "\u{201D}")
            .replace("&rsquo;", "\u{2019}")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The row of the suite's page for each file is where its reference and the
    /// words of its reading are from.
    #[test]
    fn each_reading_is_of_the_suites_own_page() {
        let page = fs::read_to_string(repository(COMMITTED).join("html/bmpsuite.html"))
            .expect("the page is committed");
        let row_of = |name: &str| {
            page.split("<tr")
                .find(|row| row.contains(&format!("\"../{name}\"")))
                .expect("the page has a row for the file")
        };
        for (name, reference) in GOOD {
            assert!(
                row_of(name).contains(&format!("\"{reference}\"")),
                "{name}: {reference}"
            );
        }
        for (name, reference, words) in READINGS {
            let row = row_of(name);
            assert!(
                row.contains(&format!("\"{reference}\"")),
                "{name}: {reference}"
            );
            // One row's words are of the file after it too.
            let of_the_pair = if name == "q/rgb24png.bmp" {
                row_of("q/rgb24jpeg.bmp")
            } else {
                row
            };
            assert!(seen(of_the_pair).contains(words), "{name}: {words}");
        }
    }

    #[test]
    fn a_sound_picture_that_is_not_its_reference_is_named() {
        let judged = |file: &str, name: &str| {
            let path = repository(COMMITTED).join(file);
            let bytes = fs::read(&path).expect("it is committed");
            let picture = Raster::new(127, 64, Layout::Rgb8, vec![0; 127 * 64 * 3])
                .expect("the size is right");
            judge(
                &output,
                Served {
                    path: &repository(COMMITTED).join(name),
                    bytes: &bytes,
                    picture: &picture,
                },
            )
        };
        assert!(matches!(judged("g/pal1.bmp", "g/pal1.bmp"), Ok(None)));
        assert!(matches!(
            judged("g/pal1.bmp", "g/pal1bg.bmp"),
            Ok(Some(apart)) if apart.starts_with("pixel 0 is [") && apart.ends_with(" in pal1bg.png")
        ));
        assert!(matches!(
            judged("g/pal1.bmp", "g/unknown.bmp"),
            Err(Stop::Broken(why)) if why == "it has no reference picture here"
        ));
    }

    #[test]
    fn an_archive_that_is_not_the_suite_is_not_opened() {
        let run = |asked: &mut Command| {
            assert!(line(asked).ends_with(ARCHIVE), "{}", line(asked));
            Ok(printed("another"))
        };
        let why = check_uncommitted(&run).expect_err("the hash is another");
        assert!(
            why.starts_with(&format!("{ARCHIVE}: its SHA-256 is ")),
            "{why}"
        );
        let unmet = check_uncommitted(&|_| Ok(failed("no route"))).expect_err("curl fails");
        assert!(
            unmet.starts_with(ARCHIVE) && unmet.ends_with("no route"),
            "{unmet}"
        );
    }
}
