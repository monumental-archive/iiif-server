// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Whether other decoders make of a master what this server makes of it.
//!
//! Every tracked master, and each page of one of several, is decoded whole by
//! `iiif-core`, and by decoders that share no code with it: `OpenJPEG` and
//! `JasPer` for classic JPEG 2000, `OpenJPEG` for HTJ2K, and libvips for every
//! other kind. `JasPer` reads no
//! HTJ2K, and the decoder of `OpenJPH` is by the author of `OpenJPEG`'s. A
//! picture the others do not make is a fault here, whatever the file. A
//! master of more than [`DEFAULT_MAX_DECODE_PIXELS`] is decoded by nobody.
//!
//! How far apart two right pictures may be follows from the file, by what
//! `facts_of` holds of its kind. It is read from the master's own header, and
//! not asked of a decoder that is judged by the answer.
//!
//! A JPEG is asked about twice. libvips judges the picture that is served, and
//! the reference software of ISO/IEC 10918 the components that are decoded,
//! before anything converts, enlarges or turns them. Either one may find a
//! fault, and one that did not judge the file is named with its reason.

extern crate alloc;

use alloc::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};
use core::{fmt, iter, mem, num::NonZero};
use std::{
    ffi::OsStr,
    fs::{self, File},
    path::{Path, PathBuf},
    process::{Command, Output},
};

use iiif_core::{
    codec::{
        CodecError, DEFAULT_MAX_DECODE_PIXELS, Master, MasterKind, jp2::codestream_of, open_master,
        open_page, simple::stored_components,
    },
    colour::Engine,
    eval::evaluate,
    grammar::ImageRequest,
    image::{Layout, Raster},
    info::Limits,
};
use tempfile::TempDir;

use crate::{Run, audit::Findings, bytes, git, repository};

/// Where the masters are: what the nightly search of each decoder kept, and the
/// fixtures.
const MASTERS: [&str; 10] = [
    "fuzz/corpus/master_tiff",
    "fuzz/corpus/master_jpeg2000",
    "fuzz/corpus/master_jpeg",
    "fuzz/corpus/master_png",
    "fuzz/corpus/master_gif",
    "fuzz/corpus/master_webp",
    "fuzz/corpus/master_bmp",
    "fuzz/corpus/master_pnm",
    "fuzz/corpus/master_jxl",
    "tests/fixtures",
];

/// Where the suites of test files are, each of which has a test of its own that
/// judges its files by its own rule.
const SUITES: &str = "vendor";

/// The furthest a sample may be from libvips's where each converts the colour of
/// gray or RGB of 8 bits by the master's profile: libvips is within 1 of exact
/// arithmetic there, and so is this server.
const CONVERTED: u8 = 2;

/// The same of 16 bits, where libvips is within 2.
const CONVERTED_DEEP: u8 = 3;

/// The furthest it may be where the master is in inks.
const CONVERTED_INKS: u8 = 6;

/// Why libvips has no opinion of a master whose colour it takes for sRGB, or
/// whose white it takes for the most that its samples hold.
const UNREAD: &str = "it does not read the colour that the file states";

/// Why libvips has no opinion of a lossless JPEG in arithmetic coding.
const UNCODED: &str = "it reads no lossless JPEG in arithmetic coding";

/// What follows the name of a file that libvips is to refuse where it finds
/// anything wrong with it.
const STRICTLY: &str = "[fail_on=warning]";

/// The statements that write the components of the JPEG that the first argument
/// names, as the reference software decodes them, to a file that the second
/// names. They print why where it does not decode, and fail where it is not
/// asked.
///
/// They are here for the reason that the validator's are in
/// [`crate::validator`].
const COMPONENTS: &str = "\
import sys
import libjpeg
try:
    samples = libjpeg.decode(sys.argv[1], colour_transform=0)
except RuntimeError as refusal:
    sys.exit(print(refusal))
samples.tofile(sys.argv[2])
";

/// The start of an Adobe segment of version 0, which the reference software
/// refuses. The `jpeg-encoder` crate writes one.
const UNVERSIONED: &[u8; 11] = b"\xFF\xEE\0\x0EAdobe\0\0";

/// What the vote holds of a master, by its kind and its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Facts {
    /// Whether its coding loses nothing.
    is_lossless: bool,
    /// Whether its samples are luma and chroma that a decoder converts to RGB.
    /// Each rounds that its own way.
    is_luma_and_chroma: bool,
    /// How its deeper samples are served.
    depth: Depth,
    /// Who else decodes it.
    references: Decoders,
}

/// How samples of another depth become the 8 bits that are served, by the
/// design spec's source-format matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Depth {
    /// They have 8 bits.
    Eight,
    /// Each becomes its high byte.
    HighByte,
    /// Each is rounded to the nearest.
    Nearest,
}

/// The reference decoders of a master.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decoders {
    /// `opj_decompress` and `jasper`, which share no code.
    OpenJpegAndJasper,
    /// `opj_decompress`.
    OpenJpeg,
    /// `vips`, which takes for sRGB a colour that it does not read. Of the two
    /// above none is stated that way: the harness hands their profile on.
    Libvips {
        /// Whether the file states its colour in a way that `vips` 8.19.0
        /// does not read.
        is_unread: bool,
    },
}

/// Why a program gives nothing.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stop {
    /// It fails, in these words.
    Failed(String),
    /// It could not be asked.
    Broken(String),
}

/// What one reference decoder says of a master.
#[derive(Debug)]
struct Opinion {
    /// The program.
    by: &'static str,
    /// Its picture, or its words of refusal.
    answer: Result<Raster, String>,
}

/// What becomes of asking one reference decoder.
#[derive(Debug)]
enum Reply {
    /// It has an opinion.
    Opinion(Opinion),
    /// It has none, for a reason that is its own and not the master's.
    Silence(String),
}

/// The opinions there are of a master.
#[derive(Debug)]
enum Opinions {
    /// No reference has one, for these reasons.
    None(String),
    /// One has.
    One(Opinion),
    /// Two that share no code have.
    Two(Opinion, Opinion),
}

/// What the references say of a master, and how near a right picture is.
#[derive(Debug)]
struct Asked {
    /// Their opinions.
    opinions: Opinions,
    /// The furthest one sample may be from another decoder's.
    most: u8,
}

/// What one of the two judges of a JPEG says of it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Say {
    /// What it makes of the file is this server's.
    Agrees,
    /// It is not, as these words say.
    Differs(String),
    /// It is not asked, for this reason, which the file's kind has.
    NoOpinion(String),
    /// It gives nothing of a file of a kind that it reads, in these words.
    Refuses(String),
}

/// What the vote on a master comes to.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// Every opinion is this server's.
    Agreed,
    /// So is the one opinion there is. The other judge has none, for this reason.
    AgreedWithout(String),
    /// This server is alone in what it makes, as these words say.
    Finding(String),
    /// Two references differ, as these words say.
    Undecided(String),
    /// The one opinion is a refusal, in these words.
    Alone(String),
    /// There is no opinion, for this reason.
    Unheard(String),
}

/// How many masters came to each verdict, and how many opinions there were.
#[derive(Debug, Default, PartialEq, Eq)]
struct Tally {
    /// Those served, by their kind and the number of the references' opinions.
    served: BTreeMap<(MasterKind, u8), u32>,
    /// Those of [`Verdict::Agreed`].
    agreed: u32,
    /// Those of [`Verdict::Finding`].
    findings: u32,
    /// Those of [`Verdict::Undecided`].
    undecided: u32,
    /// Those of [`Verdict::Alone`].
    alone: u32,
    /// Those of [`Verdict::Unheard`].
    unheard: u32,
    /// Those that open and do not decode, on which there is no vote.
    undecoded: u32,
}

impl Tally {
    /// Count a master of this `kind`, of which there is this `number` of opinions,
    /// by what the `vote` on it came to.
    fn count(&mut self, kind: MasterKind, number: u8, vote: &Verdict) {
        let masters = match vote {
            Verdict::Agreed | Verdict::AgreedWithout(_) => &mut self.agreed,
            Verdict::Finding(_) => &mut self.findings,
            Verdict::Undecided(_) => &mut self.undecided,
            Verdict::Alone(_) => &mut self.alone,
            Verdict::Unheard(_) => &mut self.unheard,
        };
        *masters = masters.saturating_add(1);
        let served = self.served.entry((kind, number)).or_default();
        *served = served.saturating_add(1);
    }
}

impl fmt::Display for Tally {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} agreed, {} findings, {} without a verdict, {} refused by their one reference, {} \
             without an opinion, {} not decoded here",
            self.agreed, self.findings, self.undecided, self.alone, self.unheard, self.undecoded
        )?;
        for ((kind, opinions), masters) in &self.served {
            write!(f, "; {masters} {kind} by {opinions}")?;
        }
        Ok(())
    }
}

/// One page of a master: of any but a TIFF of several, the whole of it.
///
/// Its display is what follows the file's name in its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Page {
    /// Its number, from 1, where the file has several.
    number: Option<NonZero<u32>>,
    /// The number of its own image in the chain of a TIFF, from 0.
    image: usize,
    /// Where the directory of that image is, in a TIFF.
    directory: usize,
}

impl fmt::Display for Page {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.number.map_or(Ok(()), |number| write!(f, "/{number}"))
    }
}

impl Page {
    /// The master that this page of `file` is, its colours converted by
    /// `engine`.
    ///
    /// # Errors
    ///
    /// This server refuses it.
    fn open(self, file: File, engine: &Engine) -> Result<Box<dyn Master>, CodecError> {
        match self.number {
            Some(number) => open_page(file, number, engine),
            None => open_master(file, DEFAULT_MAX_DECODE_PIXELS, engine),
        }
    }
}

/// The pages of the file `master`, one at least. They are read from its own
/// directories, and not asked of the decoder that is judged.
fn pages_of(master: &[u8]) -> Vec<Page> {
    let begun = Tiff(master).pages();
    if let [_, _, ..] = begun.as_slice() {
        iter::successors(Some(NonZero::<u32>::MIN), |number| number.checked_add(1))
            .zip(begun)
            .map(|(number, (image, directory))| Page {
                number: Some(number),
                image,
                directory,
            })
            .collect()
    } else {
        vec![Page {
            number: None,
            image: 0,
            directory: Tiff(master).first().unwrap_or(0),
        }]
    }
}

/// Vote on every tracked master of the repository at `root`, and on each page
/// of one of several.
///
/// # Errors
///
/// The masters cannot be listed or read, there are none, or a reference
/// decoder cannot be run.
#[inline]
pub fn check(run: Run<'_>, root: &Path) -> Result<Findings, String> {
    let home = root
        .canonicalize()
        .map_err(|err| format!("{}: {err}", root.display()))?;
    let engine = Engine::default();
    let mut tally = Tally::default();
    let (mut said, mut faults) = (Vec::new(), Vec::new());
    for path in tracked(run, &home)? {
        // As git names it, on every platform.
        let name = path
            .strip_prefix(&home)
            .unwrap_or(&path)
            .iter()
            .map(OsStr::to_string_lossy)
            .collect::<Vec<_>>()
            .join("/");
        let bytes = fs::read(&path).map_err(|err| format!("{name}: {err}"))?;
        for page in pages_of(&bytes) {
            let failed = |what: String| format!("{name}{page}: {what}");
            let file = File::open(&path).map_err(|err| failed(err.to_string()))?;
            let Ok(mut master) = page.open(file, &engine) else {
                continue;
            };
            master.set_internal_parallelism(true);
            let kind = master.kind();
            let facts = match facts_of(kind, &bytes, page) {
                Ok(facts) => facts,
                Err(what) => {
                    faults.push(failed(what));
                    continue;
                }
            };
            let (width, height) = master.dimensions();
            let area = NonZero::<u64>::from(width).saturating_mul(height.into());
            let (number, vote) = if area > DEFAULT_MAX_DECODE_PIXELS {
                let why =
                    format!("its picture is {width}\u{d7}{height}, more than is decoded whole");
                (0, Verdict::Unheard(why))
            } else if let Ok(here) = decoded_or_refused(master.as_mut()).map_err(failed)? {
                judged(run, (&path, page), &bytes, (kind, facts), &here).map_err(failed)?
            } else {
                tally.undecoded = tally.undecoded.saturating_add(1);
                continue;
            };
            tally.count(kind, number, &vote);
            match vote {
                Verdict::Agreed => {}
                Verdict::AgreedWithout(why) => said.push(failed(format!("agreed by one: {why}"))),
                Verdict::Finding(what) => faults.push(failed(what)),
                Verdict::Undecided(what) => said.push(failed(format!("no verdict: {what}"))),
                Verdict::Alone(what) => said.push(failed(format!("one opinion: {what}"))),
                Verdict::Unheard(what) => said.push(failed(format!("no opinion: {what}"))),
            }
        }
    }
    if tally == Tally::default() && faults.is_empty() {
        return Err(format!("{}: no master to judge", root.display()));
    }
    said.push(tally.to_string());
    Ok(Findings::new(said, faults))
}

/// How the picture `here` that is served of a file differs from what the
/// references of the vote make of it, or `None` where each of them agrees.
///
/// It is the whole picture of the file at `path`, whose bytes are `master`, and of
/// one of several pages it is the first.
///
/// # Errors
///
/// [`Stop::Failed`] where the references do not judge the picture, with the
/// reason: one of them refuses the file or has no opinion of it, two differ, or
/// the vote holds nothing of its kind. [`Stop::Broken`] where one cannot be asked,
/// or this server does not open the file.
#[inline]
pub fn served_apart(
    run: Run<'_>,
    path: &Path,
    master: &[u8],
    here: &Raster,
) -> Result<Option<String>, Stop> {
    let broken = |what: &dyn fmt::Display| Stop::Broken(what.to_string());
    let page = *pages_of(master)
        .first()
        .ok_or_else(|| broken(&"it has no page"))?;
    let file = File::open(path).map_err(|err| broken(&err))?;
    let kind = page
        .open(file, &Engine::default())
        .map_err(|err| broken(&err))?
        .kind();
    let facts = facts_of(kind, master, page).map_err(Stop::Failed)?;
    let (_, vote) = judged(run, (path, page), master, (kind, facts), here).map_err(Stop::Broken)?;
    match vote {
        Verdict::Agreed => Ok(None),
        Verdict::Finding(what) => Ok(Some(what)),
        Verdict::AgreedWithout(why)
        | Verdict::Undecided(why)
        | Verdict::Alone(why)
        | Verdict::Unheard(why) => Err(Stop::Failed(why)),
    }
}

/// The vote on the picture `here` that is served of a page of the file at a path,
/// whose bytes are `master`, and how many judged it. It is of a kind of which
/// these facts are held.
///
/// # Errors
///
/// A reference cannot be asked.
fn judged(
    run: Run<'_>,
    file: (&Path, Page),
    master: &[u8],
    (kind, facts): (MasterKind, Facts),
    here: &Raster,
) -> Result<(u8, Verdict), String> {
    if kind == MasterKind::Jpeg {
        let served = match unasked_of_libvips(master) {
            Some(why) => Say::NoOpinion(format!("vips has no opinion: {why}")),
            None => of_the_picture(run, file, facts, here)?,
        };
        let stored = of_the_components(components_apart(run, master))?;
        return Ok(verdict_on_a_jpeg(stored, served));
    }
    let (path, page) = file;
    let Asked { opinions, most } = ask(run, path, master, page, facts)?;
    Ok((opinions.number(), verdict(here, &opinions, most)))
}

/// The whole picture of `master` at its full size, which no limit cuts, or why
/// it does not decode.
///
/// # Errors
///
/// The request for it cannot be made.
pub(crate) fn decoded_or_refused(
    master: &mut dyn Master,
) -> Result<Result<Raster, CodecError>, String> {
    let (width, height) = master.dimensions();
    let request = ImageRequest::parse("full/max/0/default.png").map_err(|err| err.to_string())?;
    let limits = Limits::new(
        NonZero::<u32>::MAX,
        NonZero::<u32>::MAX,
        NonZero::<u64>::MAX,
    );
    let plan = evaluate(&request, width, height, master.layout(), limits)
        .map_err(|err| err.to_string())?;
    Ok(master.decode_crop(plan.crop, (plan.out_w, plan.out_h)))
}

/// Every tracked file under [`MASTERS`] in the repository at `root`, once
/// each: the corpus links to the fixtures. A link into [`SUITES`] is passed
/// over.
///
/// # Errors
///
/// `git` does not list them, or one is not there.
fn tracked(run: Run<'_>, root: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let listed = bytes(
        run,
        git::command(root)
            .args(["ls-files", "-z", "--"])
            .args(MASTERS),
    )?;
    let suites = root.join(SUITES);
    String::from_utf8_lossy(&listed)
        .split_terminator('\0')
        .map(|name| {
            root.join(name)
                .canonicalize()
                .map_err(|err| format!("{name}: {err}"))
        })
        .filter(|master| !master.as_ref().is_ok_and(|path| path.starts_with(&suites)))
        .collect()
}

/// What the vote holds of the `page` of `master`, a file of this `kind`.
///
/// # Errors
///
/// It is a TIFF in a compression that nothing is held of.
fn facts_of(kind: MasterKind, master: &[u8], page: Page) -> Result<Facts, String> {
    let of_jpeg_2000 = |references| Facts {
        is_lossless: is_reversible(master),
        is_luma_and_chroma: is_a_jp2_of_luma_and_chroma(master),
        depth: Depth::Nearest,
        references,
    };
    Ok(match kind {
        MasterKind::Jp2 | MasterKind::Jpeg2000Codestream => {
            of_jpeg_2000(Decoders::OpenJpegAndJasper)
        }
        MasterKind::Jph | MasterKind::Htj2kCodestream => of_jpeg_2000(Decoders::OpenJpeg),
        MasterKind::Tiff => Facts {
            is_lossless: match tag(master, page.directory, 259) {
                // None, CCITT Group 4, LZW, deflate by its two numbers, and
                // PackBits.
                None | Some(1 | 4 | 5 | 8 | 0x80B2 | 0x8005) => true,
                // JPEG.
                Some(7) => is_a_tiff_of_lossless_jpeg(master, page.directory),
                // WebP.
                Some(0xC351) => is_a_tiff_of_lossless_webp(master),
                Some(other) => {
                    return Err(format!(
                        "the vote holds nothing of a TIFF of compression {other}"
                    ));
                }
            },
            is_luma_and_chroma: tag(master, page.directory, 262) == Some(6),
            depth: Depth::HighByte,
            references: Decoders::Libvips { is_unread: false },
        },
        MasterKind::Jpeg => Facts {
            is_lossless: is_a_lossless_jpeg(master),
            is_luma_and_chroma: is_a_jpeg_of_luma_and_chroma(master),
            depth: Depth::Eight,
            references: Decoders::Libvips {
                is_unread: is_adobe_rgb_by_exif(master),
            },
        },
        MasterKind::Png => Facts {
            is_lossless: true,
            is_luma_and_chroma: false,
            depth: Depth::HighByte,
            references: Decoders::Libvips {
                is_unread: is_a_png_of_unread_colour(master),
            },
        },
        MasterKind::Webp => {
            let is_lossless = !is_a_lossy_webp(master);
            Facts {
                is_lossless,
                is_luma_and_chroma: !is_lossless,
                depth: Depth::Eight,
                references: Decoders::Libvips { is_unread: false },
            }
        }
        // A palette loses colours as a GIF is made, and none as it is read.
        MasterKind::Gif | MasterKind::Bmp => Facts {
            is_lossless: true,
            is_luma_and_chroma: false,
            depth: Depth::Eight,
            references: Decoders::Libvips { is_unread: false },
        },
        MasterKind::Pnm => Facts {
            is_lossless: true,
            is_luma_and_chroma: false,
            depth: Depth::HighByte,
            references: Decoders::Libvips {
                is_unread: !matches!(largest_sample(master), Some(255 | u16::MAX)),
            },
        },
        MasterKind::JpegXl => Facts {
            // Its header says, and nothing here reads one. A lossless file is
            // held to its pixels by the tests of the codec.
            is_lossless: false,
            is_luma_and_chroma: false,
            depth: Depth::HighByte,
            references: Decoders::Libvips { is_unread: false },
        },
    })
}

impl Facts {
    /// The furthest a sample may be from another decoder's, where no profile
    /// converts the colour.
    fn most(self) -> u8 {
        u8::from(!self.is_lossless || self.is_luma_and_chroma)
    }
}

/// The segment `wanted` of the main header of a codestream, which ends where
/// the first tile-part starts (ITU-T T.800, Annex A).
fn main_segment(stream: &[u8], wanted: u8) -> Option<&[u8]> {
    segments(stream)
        .take_while(|(marker, _)| *marker != 0x90)
        .find_map(|(marker, body)| (marker == wanted).then_some(body))
}

/// Whether the coding style of a JPEG 2000 `master` names the reversible
/// transformation.
fn is_reversible(master: &[u8]) -> bool {
    codestream_of(master)
        .and_then(|stream| main_segment(stream, 0x52)?.get(9))
        .is_some_and(|transformation| *transformation == 1)
}

/// The furthest that a sample of gray or RGB may be from another decoder's where
/// each converts it, from 16 bits where the master `is_deep`.
const fn furthest_converted(is_deep: bool) -> u8 {
    if is_deep { CONVERTED_DEEP } else { CONVERTED }
}

/// The components of a JPEG 2000 `master`: of each the depth of its samples less
/// one, under a bit for their sign, and its sampling both ways (ITU-T T.800,
/// Table A.9).
fn components_of(master: &[u8]) -> &[[u8; 3]] {
    let listed = codestream_of(master).and_then(|stream| main_segment(stream, 0x51)?.get(36..));
    listed.unwrap_or(&[]).as_chunks().0
}

/// Whether a JPEG 2000 `master` has samples of more than 8 bits.
fn is_a_deep_jp2(master: &[u8]) -> bool {
    components_of(master)
        .iter()
        .any(|[depth, _, _]| depth & 0x7F > 7)
}

/// Whether a JPEG 2000 `master` is luma and chroma: its file says that it is
/// sYCC, or a component is sampled unlike the first, which decoders take for
/// the same. The transformation of a codestream's own is not that: the
/// reversible one is exact.
fn is_a_jp2_of_luma_and_chroma(master: &[u8]) -> bool {
    let is_sycc = colour_box(master).is_some_and(|content| {
        content.first() == Some(&1) && content.get(3..7) == Some(&[0, 0, 0, 18])
    });
    let mut samplings = components_of(master)
        .iter()
        .map(|[_, across, down]| (across, down));
    let first = samplings.next();
    let is_subsampled = samplings.any(|each| Some(each) != first);
    is_sycc || is_subsampled
}

/// What the frame header of a JPEG says (ITU-T T.81, B.2.2).
struct JpegFrame<'file> {
    /// Its marker.
    marker: u8,
    /// How many pixels a row has.
    width: u16,
    /// Of each component its name, its sampling both ways and its quantization
    /// table.
    components: &'file [[u8; 3]],
}

/// The frame header of a JPEG.
fn frame(master: &[u8]) -> Option<JpegFrame<'_>> {
    let (marker, body) = jpeg_segments(master).find(|(marker, _)| {
        matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC)
    })?;
    let ([_, _, _, left, right, _], listed) = body.split_first_chunk()?;
    Some(JpegFrame {
        marker,
        width: u16::from_be_bytes([*left, *right]),
        components: listed.as_chunks().0,
    })
}

impl JpegFrame<'_> {
    /// Whether it is of one of the lossless processes (ITU-T T.81, Table B.1).
    const fn is_lossless(&self) -> bool {
        matches!(self.marker, 0xC3 | 0xC7 | 0xCB | 0xCF)
    }

    /// Of each component whether it is stored at full size, a sample of it for
    /// every pixel (ITU-T T.81, A.1.1).
    fn at_full_size(&self) -> Vec<bool> {
        let sampling = |[_, both, _]: &[u8; 3]| (both >> 4_u32, both & 0x0F);
        let most = self
            .components
            .iter()
            .map(sampling)
            .reduce(|(across, down), (other, another)| (across.max(other), down.max(another)));
        self.components
            .iter()
            .map(|component| Some(sampling(component)) == most)
            .collect()
    }

    /// How the components `ours` differ from `theirs`, those of the reference
    /// software: at the first sample of one stored at full size that is further
    /// from theirs than the 1 that ITU-T T.83 allows a decoder, or that differs in
    /// a lossless frame. How one that is subsampled is enlarged is each decoder's
    /// choice.
    fn difference(&self, ours: &[u8], theirs: &[u8]) -> Option<String> {
        if ours.len() != theirs.len() {
            return Some(format!(
                "{} samples here, {} libjpeg",
                ours.len(),
                theirs.len()
            ));
        }
        let most = u8::from(!self.is_lossless());
        let held = self.at_full_size();
        let count = held.len().max(1);
        let places = (0_u32..).flat_map(|y| (0..self.width).map(move |x| (x, y)));
        let mut pixels = places.zip(ours.chunks(count).zip(theirs.chunks(count)));
        pixels.find_map(|((x, y), (pixel, against))| {
            let samples = (1_u8..).zip(&held).zip(pixel.iter().zip(against));
            samples
                .filter(|((_, is_held), _)| **is_held)
                .find(|(_, (sample, wanted))| sample.abs_diff(**wanted) > most)
                .map(|((component, _), (sample, wanted))| {
                    format!("component {component} at {x},{y} is {sample} here, {wanted} libjpeg")
                })
        })
    }
}

/// Whether a JPEG is of one of the lossless processes (ITU-T T.81, Table B.1).
fn is_a_lossless_jpeg(master: &[u8]) -> bool {
    frame(master).is_some_and(|header| header.is_lossless())
}

/// Whether a JPEG is luma and chroma, by its Adobe segment or its JFIF one. By
/// libjpeg-turbo's rule one with neither is, unless it is lossless.
fn is_a_jpeg_of_luma_and_chroma(master: &[u8]) -> bool {
    let has_colour = frame(master).is_some_and(|header| header.components.len() > 1);
    let marked = jpeg_segments(master).find_map(|(marker, body)| match marker {
        0xEE => Some(*body.strip_prefix(b"Adobe")?.get(6)? != 0),
        0xE0 => body.starts_with(b"JFIF\0").then_some(true),
        _ => None,
    });
    has_colour && marked.unwrap_or_else(|| !is_a_lossless_jpeg(master))
}

/// Whether what a PNG says of its colour is something that libvips does not
/// read. The first of these chunks that it has is what it says (PNG, third
/// edition, 4.3), and libvips converts by `iCCP` alone. `cHRM` is not among
/// them: this server converts by it only where there is a `gAMA` (issue 45),
/// so one alone leaves sRGB, as libvips takes it.
fn is_a_png_of_unread_colour(master: &[u8]) -> bool {
    let chunks: Vec<_> = chunks(master).collect();
    [b"cICP", b"iCCP", b"sRGB", b"gAMA"]
        .into_iter()
        .find(|name| chunks.contains(name))
        .is_some_and(|name| !matches!(name, b"iCCP" | b"sRGB"))
}

/// Whether a WebP is coded with loss: it holds a chunk of VP8 itself, or in its
/// first frame.
fn is_a_lossy_webp(master: &[u8]) -> bool {
    let mut rest = master.get(12..).unwrap_or(&[]);
    let mut names = iter::from_fn(move || {
        let (name, after) = rest.split_first_chunk::<4>()?;
        let (size, content) = after.split_first_chunk()?;
        let length = usize::try_from(u32::from_le_bytes(*size)).ok()?;
        // The chunks of a frame follow the 16 bytes that place it.
        let skipped = if name == b"ANMF" {
            16
        } else {
            length.checked_next_multiple_of(2)?
        };
        rest = content.get(skipped..)?;
        Some(name)
    });
    names.any(|name| name == b"VP8 ")
}

/// The names of the chunks of a PNG.
fn chunks(png: &[u8]) -> impl Iterator<Item = &[u8; 4]> {
    let mut rest = png.get(8..).unwrap_or(&[]);
    iter::from_fn(move || {
        let (size, after) = rest.split_first_chunk()?;
        let (name, content) = after.split_first_chunk()?;
        // Four bytes of checksum follow the content.
        let length = usize::try_from(u32::from_be_bytes(*size)).ok()?;
        rest = content.get(length..)?.get(4..)?;
        Some(name)
    })
}

/// The marker segments that follow the two bytes `stream` starts with, each a
/// marker's second byte and what follows its length.
fn segments(stream: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut rest = stream.get(2..).unwrap_or(&[]);
    iter::from_fn(move || {
        let (&[0xFF, marker, high, low], after) = rest.split_first_chunk()? else {
            return None;
        };
        let length = usize::from(u16::from_be_bytes([high, low])).checked_sub(2)?;
        let (body, next) = after.split_at_checked(length)?;
        rest = next;
        Some((marker, body))
    })
}

/// The marker segments of a JPEG before its first scan. Bytes between two are
/// read past, as decoders do.
fn jpeg_segments(jpeg: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut rest = jpeg.get(2..).unwrap_or(&[]);
    iter::from_fn(move || {
        let start = rest
            .array_windows()
            .position(|pair| matches!(pair, [0xFF, 0x01..=0xFE]))?;
        let (&[_, marker, high, low], after) = rest.get(start..)?.split_first_chunk()?;
        let length = usize::from(u16::from_be_bytes([high, low])).checked_sub(2)?;
        let (body, next) = after.split_at_checked(length)?;
        rest = next;
        Some((marker, body))
    })
    .take_while(|(marker, _)| *marker != 0xDA)
}

/// The value of the tag `wanted`, one of 16 bits, of the image whose
/// `directory` is at that place of the TIFF `file`.
fn tag(file: &[u8], directory: usize, wanted: usize) -> Option<usize> {
    let tiff = Tiff(file);
    tiff.number(tiff.field(directory, wanted)?, 2)
}

/// Whether every tile, or every strip, of the image whose `directory` is at that
/// place of the TIFF `file` is a lossless JPEG.
fn is_a_tiff_of_lossless_jpeg(file: &[u8], directory: usize) -> bool {
    let tiff = Tiff(file);
    let places = tiff
        .numbers(directory, 324)
        .or_else(|| tiff.numbers(directory, 273));
    places.is_some_and(|starts| {
        starts
            .into_iter()
            .all(|start| file.get(start..).is_some_and(is_a_lossless_jpeg))
    })
}

/// Whether every WebP in the TIFF `file` is lossless: the first chunk of one
/// names its coding, right after the name of the format.
fn is_a_tiff_of_lossless_webp(file: &[u8]) -> bool {
    let mut codings = file
        .windows(8)
        .filter_map(|run| run.strip_prefix(b"WEBP"))
        .peekable();
    codings.peek().is_some() && codings.all(|coding| coding == b"VP8L")
}

/// Whether a JPEG says by EXIF that it is Adobe RGB, and has no profile: its
/// interoperability index is `R03`. An EXIF block is a TIFF, whose first
/// directory leads to that of EXIF, and that one to the interoperability one.
fn is_adobe_rgb_by_exif(master: &[u8]) -> bool {
    let index = || {
        let block = jpeg_segments(master).find_map(|(marker, body)| {
            (marker == 0xE1).then(|| body.strip_prefix(b"Exif\0\0"))?
        })?;
        let tiff = Tiff(block);
        let exif = tiff.number(tiff.field(tiff.first()?, 0x8769)?, 4)?;
        let interoperability = tiff.number(tiff.field(exif, 0xA005)?, 4)?;
        block.get(tiff.field(interoperability, 1)?..)
    };
    let has_profile = jpeg_segments(master)
        .any(|(marker, body)| marker == 0xE2 && body.starts_with(b"ICC_PROFILE\0"));
    !has_profile && index().is_some_and(|value| value.starts_with(b"R03"))
}

/// The bytes of a TIFF.
#[derive(Clone, Copy)]
struct Tiff<'file>(&'file [u8]);

impl Tiff<'_> {
    /// The number of so many bytes `wide` at `at`, in the file's own order.
    fn number(self, at: usize, wide: usize) -> Option<usize> {
        let digits = self.0.get(at..)?.get(..wide)?;
        let push = |value: usize, byte: &u8| value.wrapping_shl(8) | usize::from(*byte);
        Some(if self.0.starts_with(b"II") {
            digits.iter().rev().fold(0, push)
        } else {
            digits.iter().fold(0, push)
        })
    }

    /// Whether it is a `BigTIFF`.
    fn is_big(self) -> bool {
        self.number(2, 2) == Some(43)
    }

    /// Where its first directory is.
    fn first(self) -> Option<usize> {
        if self.is_big() {
            self.number(8, 8)
        } else {
            self.number(4, 4)
        }
    }

    /// The width of a directory's count, an entry's length, and where the value
    /// is in an entry, which is as wide as a place in the file.
    fn widths(self) -> (usize, usize, usize) {
        if self.is_big() {
            (8, 20, 12)
        } else {
            (2, 12, 8)
        }
    }

    /// Where the directory after the one at `directory` is, if one is.
    fn next(self, directory: usize) -> Option<usize> {
        let (count, entry, value) = self.widths();
        let entries = self.number(directory, count)?.checked_mul(entry)?;
        let after = directory.checked_add(count)?.checked_add(entries)?;
        self.number(after, entry.saturating_sub(value))
            .filter(|place| *place > 0)
    }

    /// The number and the place of the image that each page begins with, where
    /// the file is a TIFF: its first, and every other that is not marked as a
    /// reduced version of one (`NewSubfileType`, bit 0).
    fn pages(self) -> Vec<(usize, usize)> {
        if !matches!(self.0.first_chunk(), Some(b"II" | b"MM"))
            || !matches!(self.number(2, 2), Some(42 | 43))
        {
            return Vec::new();
        }
        let is_reduced = |directory| {
            let kind = self.field(directory, 254).and_then(|at| self.number(at, 4));
            kind.is_some_and(|bits| bits & 1 == 1)
        };
        // A chain that leads back to a directory ends there.
        let mut passed = BTreeSet::new();
        iter::successors(self.first(), |directory| self.next(*directory))
            .take_while(|directory| passed.insert(*directory))
            .enumerate()
            .filter(|(image, directory)| *image == 0 || !is_reduced(*directory))
            .collect()
    }

    /// The values of the tag `wanted` of the `directory` at that place, which are
    /// unsigned numbers of 16, 32 or 64 bits, or `None` where they are not or the
    /// file ends before them.
    fn numbers(self, directory: usize, wanted: usize) -> Option<Vec<usize>> {
        let (_, entry, value) = self.widths();
        let room = entry.checked_sub(value)?;
        let at = self.field(directory, wanted)?;
        let start = at.checked_sub(value)?;
        let wide = match self.number(start.checked_add(2)?, 2)? {
            3 => 2,
            4 => 4,
            16 => 8,
            _ => return None,
        };
        let count = self.number(start.checked_add(4)?, room)?;
        // Values that do not fit in the entry are where it says.
        let first = if count.checked_mul(wide)? <= room {
            at
        } else {
            self.number(at, room)?
        };
        (first..)
            .step_by(wide)
            .take(count)
            .map(|place| self.number(place, wide))
            .collect()
    }

    /// Where the value of the tag `wanted` is, or where its place is written,
    /// by the `directory` at that place.
    fn field(self, directory: usize, wanted: usize) -> Option<usize> {
        let (count, entry, value) = self.widths();
        // The count may be any number: the entries end with the file.
        let (at, _) = (directory.checked_add(count)?..)
            .step_by(entry)
            .take(self.number(directory, count)?)
            .map_while(|at| Some((at, self.number(at, 2)?)))
            .find(|(_, found)| *found == wanted)?;
        at.checked_add(value)
    }
}

/// What the first colour specification box of a JP2 holds (ISO/IEC 15444-1,
/// I.5.3.3).
fn colour_box(master: &[u8]) -> Option<&[u8]> {
    let (start, _) = master
        .windows(8)
        .enumerate()
        .find(|(_, window)| window.ends_with(b"colr"))?;
    let whole = master.get(start..)?;
    let length = usize::try_from(u32::from_be_bytes(*whole.first_chunk()?)).ok()?;
    whole.get(8..length)
}

/// The colour profile of a JP2: what follows the method, which is 2, the
/// precedence and the approximation.
fn profile(master: &[u8]) -> Option<&[u8]> {
    colour_box(master)?.strip_prefix(b"\x02")?.get(2..)
}

/// Ask the references of the `page` of a `master`, the file at `path`, of which
/// these `facts` are held, for its picture.
///
/// # Errors
///
/// One cannot be asked.
fn ask(
    run: Run<'_>,
    path: &Path,
    master: &[u8],
    page: Page,
    facts: Facts,
) -> Result<Asked, String> {
    let scratch = TempDir::new().map_err(|err| format!("a scratch directory: {err}"))?;
    if let Decoders::Libvips { is_unread } = facts.references {
        let (reply, most) = ask_libvips(run, (path, page), scratch.path(), facts, is_unread)?;
        return Ok(Asked {
            opinions: reply.alone(),
            most,
        });
    }
    let mut most = facts.most();
    // Neither decoder converts colours, or says that there is a profile.
    let icc = scratch.path().join("profile.icc");
    let stated = profile(master)
        .map(|bytes| fs::write(&icc, bytes).map(|()| icc.as_path()))
        .transpose()
        .map_err(|err| format!("{}: {err}", icc.display()))?;
    if stated.is_some() {
        most = furthest_converted(is_a_deep_jp2(master));
    }
    let shown = |written: &Path| whole(run, written, stated, facts.depth);

    let written = scratch.path().join("openjpeg.pnm");
    let read = tried(
        run,
        Command::new("opj_decompress")
            .arg("-i")
            .arg(path)
            .arg("-o")
            .arg(&written),
    );
    let openjpeg = reply("opj_decompress", read.map(drop), || shown(&written))?;
    if facts.references == Decoders::OpenJpeg {
        let opinions = openjpeg.alone();
        return Ok(Asked { opinions, most });
    }
    // `imginfo` is JasPer's own: it reads the whole picture, and writes none.
    let whole_read = tried(run, Command::new("imginfo").arg("-f").arg(path));
    let jasper = reply("jasper", whole_read.map(drop), || {
        let picture = scratch.path().join("jasper.pnm");
        tried(
            run,
            Command::new("jasper")
                .arg("--input")
                .arg(path)
                .arg("--output")
                .arg(&picture),
        )?;
        shown(&picture)
    })?;
    let opinions = openjpeg.beside(jasper);
    Ok(Asked { opinions, most })
}

/// Ask `vips` for the picture of a page of the file at a path, of which these
/// `facts` are held, by way of files in the directory `scratch`. It gives none of
/// a colour that `is_unread`. With it is how far a sample may be from it.
///
/// # Errors
///
/// It cannot be asked.
fn ask_libvips(
    run: Run<'_>,
    (path, page): (&Path, Page),
    scratch: &Path,
    facts: Facts,
    is_unread: bool,
) -> Result<(Reply, u8), String> {
    let mut most = facts.most();
    let mut strictly = path.as_os_str().to_owned();
    // `vips` counts every image of a TIFF as a page, the reduced ones too.
    strictly.push(match page.number {
        Some(_) => format!("[fail_on=warning,page={}]", page.image),
        None => STRICTLY.to_owned(),
    });
    let mut vips = Vips::new(run, scratch, strictly.into());
    let read = vips.then("copy", &[]);
    let picture = || {
        if is_unread {
            return Err(Stop::Failed(UNREAD.to_owned()));
        }
        vips.as_served(facts.depth, &mut most)
    };
    let asked = reply("vips", read, picture)?;
    Ok((asked, most))
}

/// Why libvips is not asked of a JPEG, where its headers say that it is of a kind
/// that libvips gives no right picture of.
fn unasked_of_libvips(master: &[u8]) -> Option<&'static str> {
    if frame(master).is_some_and(|header| header.marker == 0xCB) {
        Some(UNCODED)
    } else {
        is_adobe_rgb_by_exif(master).then_some(UNREAD)
    }
}

/// What libvips says of the picture `here` that is served of a page of the JPEG
/// at a path, of which these `facts` are held.
///
/// # Errors
///
/// It cannot be asked.
fn of_the_picture(
    run: Run<'_>,
    file: (&Path, Page),
    facts: Facts,
    here: &Raster,
) -> Result<Say, String> {
    let scratch = TempDir::new().map_err(|err| format!("a scratch directory: {err}"))?;
    let (reply, most) = ask_libvips(run, file, scratch.path(), facts, false)?;
    Ok(match reply {
        Reply::Opinion(Opinion { by, answer }) => match answer {
            Ok(theirs) => {
                difference(("here", here), (by, &theirs), most).map_or(Say::Agrees, Say::Differs)
            }
            Err(words) => Say::Refuses(format!("{by} refuses it: {words}")),
        },
        Reply::Silence(words) => Say::Refuses(words),
    })
}

/// How the components that this server decodes of a JPEG `master` differ from
/// those of the reference software of ISO/IEC 10918, or `None` where they do not.
///
/// Each that is stored at full size is within 1 of it at every sample, and equal
/// where the coding loses nothing.
///
/// # Errors
///
/// [`Stop::Failed`] with its words where the reference software refuses the
/// master, and [`Stop::Broken`] where it cannot be asked, or this server does not
/// decode the master.
#[inline]
pub fn components_apart(run: Run<'_>, master: &[u8]) -> Result<Option<String>, Stop> {
    let broken = |what: &dyn fmt::Display| Stop::Broken(what.to_string());
    let header = frame(master).ok_or_else(|| broken(&"no frame header is found"))?;
    let ours = stored_components(master).map_err(|err| broken(&err))?;
    let scratch = TempDir::new().map_err(|err| broken(&err))?;
    let (read, written) = (
        scratch.path().join("master.jpg"),
        scratch.path().join("components"),
    );
    fs::write(&read, versioned(master)).map_err(|err| broken(&err))?;
    let said = bytes(
        run,
        Command::new("uv")
            .args(["run", "--locked", "--project"])
            .arg(repository("tools/jpeg-reference"))
            .args(["python", "-c", COMPONENTS])
            .args([&read, &written]),
    )
    .map_err(Stop::Broken)?;
    let words = String::from_utf8_lossy(&said).trim().to_owned();
    if !words.is_empty() {
        return Err(Stop::Failed(words));
    }
    let theirs = fs::read(&written).map_err(|err| broken(&err))?;
    Ok(header.difference(&ours, &theirs))
}

/// How the samples `ours` differ from those that libvips reads of the file at
/// `path`, or `None` where they are equal.
///
/// Nothing converts, turns or cuts libvips's. One of 16 bits is two bytes in
/// `ours`, the high one first.
///
/// # Errors
///
/// [`Stop::Failed`] with its words where libvips refuses the file, and
/// [`Stop::Broken`] where it cannot be asked.
#[inline]
pub fn samples_apart(run: Run<'_>, path: &Path, ours: &[u8]) -> Result<Option<String>, Stop> {
    let scratch = TempDir::new().map_err(|err| Stop::Broken(err.to_string()))?;
    let theirs = Vips::new(run, scratch.path(), strictly(path)).stored()?;
    if ours.len() != theirs.len() {
        return Ok(Some(format!(
            "{} bytes of samples here, {} vips",
            ours.len(),
            theirs.len()
        )));
    }
    Ok(ours
        .iter()
        .zip(&theirs)
        .enumerate()
        .find(|(_, (here, there))| here != there)
        .map(|(at, (here, there))| {
            format!("byte {at} of the samples is {here} here, {there} vips")
        }))
}

/// The file at `path` as libvips is told to read it: to refuse it, and not to
/// make up what is missing.
fn strictly(path: &Path) -> PathBuf {
    let mut told = path.as_os_str().to_owned();
    told.push(STRICTLY);
    told.into()
}

/// The samples that libvips reads of a file, before anything converts them.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct StoredSamples {
    /// Each as a part of the largest that its depth holds, by rows, each channel
    /// of a pixel after another. One that is stored as a float is as it is.
    pub samples: Vec<f32>,
    /// How far apart two samples next to each other in that depth are, as such a
    /// part: floats have no such step.
    pub level: f32,
}

/// The samples that libvips reads of the file at `path`, before anything converts,
/// turns or cuts them, with their depth.
///
/// # Errors
///
/// As [`samples_apart`], and [`Stop::Broken`] where they are of a depth that this
/// does not read.
#[inline]
pub fn read_by_libvips(run: Run<'_>, path: &Path) -> Result<StoredSamples, Stop> {
    let scratch = TempDir::new().map_err(|err| Stop::Broken(err.to_string()))?;
    Vips::new(run, scratch.path(), strictly(path)).read()
}

/// A copy of a JPEG with 100 as the version in each Adobe segment that says 0.
/// Coded samples hold no marker of one.
fn versioned(master: &[u8]) -> Vec<u8> {
    let mut copy = master.to_vec();
    let mut from = 0;
    while let Some(found) = copy
        .get(from..)
        .and_then(|rest| rest.array_windows().position(|run| run == UNVERSIONED))
    {
        from = from.saturating_add(found).saturating_add(UNVERSIONED.len());
        if let Some(version) = copy.get_mut(..from).and_then(<[u8]>::last_mut) {
            *version = 100;
        }
    }
    copy
}

/// What the reference software says of a JPEG, by how the components differ that
/// are `stored` in it.
///
/// # Errors
///
/// It could not be asked.
fn of_the_components(stored: Result<Option<String>, Stop>) -> Result<Say, String> {
    match stored {
        Ok(apart) => Ok(apart.map_or(Say::Agrees, Say::Differs)),
        Err(Stop::Failed(words)) => Ok(Say::Refuses(format!("libjpeg refuses it: {words}"))),
        Err(Stop::Broken(words)) => Err(words),
    }
}

/// What the vote on a JPEG comes to, and how many judged it, by what is said of
/// the components `stored` in it and of the picture `served`.
///
/// It is a finding where either differs, and where neither agrees: nothing then
/// says that the picture is right. One that agrees is enough beside one that has
/// no opinion. Beside one that refuses the file there is no verdict.
fn verdict_on_a_jpeg(stored: Say, served: Say) -> (u8, Verdict) {
    let judged = |say: &Say| u8::from(matches!(say, Say::Agrees | Say::Differs(_)));
    let number = judged(&stored).saturating_add(judged(&served));
    let vote = match (stored, served) {
        (Say::Agrees, Say::Agrees) => Verdict::Agreed,
        (Say::Agrees, Say::NoOpinion(why)) | (Say::NoOpinion(why), Say::Agrees) => {
            Verdict::AgreedWithout(why)
        }
        (Say::Agrees, Say::Refuses(words)) | (Say::Refuses(words), Say::Agrees) => {
            Verdict::Undecided(words)
        }
        (Say::Agrees, Say::Differs(what)) | (Say::Differs(what), Say::Agrees) => {
            Verdict::Finding(what)
        }
        (
            Say::Differs(one) | Say::NoOpinion(one) | Say::Refuses(one),
            Say::Differs(other) | Say::NoOpinion(other) | Say::Refuses(other),
        ) => Verdict::Finding(format!("served here, and {one}; {other}")),
    };
    (number, vote)
}

impl Opinions {
    /// How many there are.
    const fn number(&self) -> u8 {
        match self {
            Self::None(_) => 0,
            Self::One(_) => 1,
            Self::Two(..) => 2,
        }
    }
}

impl Reply {
    /// The opinions there are where this reference is the only one.
    fn alone(self) -> Opinions {
        match self {
            Self::Opinion(opinion) => Opinions::One(opinion),
            Self::Silence(why) => Opinions::None(why),
        }
    }

    /// The opinions there are of this reference and the `other`.
    fn beside(self, other: Self) -> Opinions {
        match (self, other) {
            (Self::Opinion(one), Self::Opinion(two)) => Opinions::Two(one, two),
            (Self::Opinion(opinion), Self::Silence(_))
            | (Self::Silence(_), Self::Opinion(opinion)) => Opinions::One(opinion),
            (Self::Silence(why), Self::Silence(why_other)) => {
                Opinions::None(format!("{why}; {why_other}"))
            }
        }
    }
}

/// What the program `by` says of a master: it refuses one that it does not
/// `read`, and has no opinion of one that it reads and gives no `picture` of.
///
/// # Errors
///
/// It could not be asked.
fn reply(
    by: &'static str,
    read: Result<(), Stop>,
    picture: impl FnOnce() -> Result<Raster, Stop>,
) -> Result<Reply, String> {
    let refused = |words| {
        Reply::Opinion(Opinion {
            by,
            answer: Err(words),
        })
    };
    match read.map(|()| picture()) {
        Ok(Ok(shown)) => Ok(Reply::Opinion(Opinion {
            by,
            answer: Ok(shown),
        })),
        Ok(Err(Stop::Failed(words))) => Ok(Reply::Silence(format!(
            "{by} reads it and gives no picture: {words}"
        ))),
        Err(Stop::Failed(words)) => Ok(refused(words)),
        Ok(Err(Stop::Broken(words))) | Err(Stop::Broken(words)) => Err(words),
    }
}

/// The picture that a decoder has `written` as a PNM file, in sRGB where the
/// master states the profile `stated`, and at 8 bits by the rule `depth`.
///
/// # Errors
///
/// The file is not there or is no PNM, or libvips cannot be run on it.
fn whole(
    run: Run<'_>,
    written: &Path,
    stated: Option<&Path>,
    depth: Depth,
) -> Result<Raster, Stop> {
    let broken = |what: &dyn fmt::Display| Stop::Broken(format!("{}: {what}", written.display()));
    let picture = fs::read(written).map_err(|err| broken(&err))?;
    let largest = largest_sample(&picture).ok_or_else(|| broken(&"not a PNM file"))?;
    let steps = written.with_extension("steps");
    fs::create_dir_all(&steps).map_err(|err| broken(&err))?;
    let mut vips = Vips::new(run, &steps, written.to_owned());
    match stated.map(Path::to_string_lossy) {
        None => vips.cut_to_8_bits(depth, largest)?,
        Some(icc) if largest > 255 => {
            let deepened = f64::from(u16::MAX) / f64::from(largest);
            vips.then("linear", &[&deepened.to_string(), "0.5"])?;
            vips.then("cast", &["ushort"])?;
            vips.convert(&["--input-profile", &icc], true)?;
            vips.cut_to_8_bits(depth, u16::MAX)?;
        }
        Some(icc) => {
            vips.cut_to_8_bits(depth, largest)?;
            vips.convert(&["--input-profile", &icc], false)?;
        }
    }
    vips.raster()
}

/// The largest value a sample may have in a PNM file: the last of the four
/// words of its header, between which a comment runs to the end of its line.
fn largest_sample(file: &[u8]) -> Option<u16> {
    let mut lines = file.split(|byte| *byte == b'\n');
    let words = iter::from_fn(|| lines.next())
        .filter(|line| !line.starts_with(b"#"))
        .take(4)
        .flat_map(|line| line.split(u8::is_ascii_whitespace));
    str::from_utf8(words.filter(|word| !word.is_empty()).nth(3)?)
        .ok()?
        .parse()
        .ok()
        .filter(|largest| *largest > 0)
}

/// Run `command` and return what it prints.
///
/// # Errors
///
/// [`Stop::Failed`] with the last line it says when it fails, and
/// [`Stop::Broken`] when it cannot be started.
fn tried(run: Run<'_>, command: &mut Command) -> Result<String, Stop> {
    let ran = run(command).map_err(Stop::Broken)?;
    if ran.status.success() {
        Ok(String::from_utf8_lossy(&ran.stdout).into_owned())
    } else {
        Err(Stop::Failed(last_words(&ran)))
    }
}

/// The last line that a program said was wrong, or its status where it said
/// nothing.
fn last_words(ran: &Output) -> String {
    let words = String::from_utf8_lossy(&ran.stderr);
    let last = words.lines().rfind(|line| !line.trim().is_empty());
    last.map_or_else(|| ran.status.to_string(), |line| line.trim().to_owned())
}

/// What `vipsheader` says of a picture.
#[derive(Debug)]
struct Header {
    /// Its fields, by name.
    fields: BTreeMap<String, String>,
}

impl Header {
    /// The value of the field `name`.
    fn get(&self, name: &str) -> &str {
        self.fields.get(name).map_or("", String::as_str)
    }

    /// The value of the field `name`, a number, or 0 where it is none.
    fn number(&self, name: &str) -> u32 {
        self.get(name).parse().unwrap_or(0)
    }
}

/// A picture that `vips` changes step by step, each into a file of its own.
struct Vips<'run> {
    /// What runs `vips`.
    run: Run<'run>,
    /// Where the files go.
    scratch: &'run Path,
    /// The picture as it now is.
    file: PathBuf,
    /// How many files there are.
    steps: u32,
}

impl<'run> Vips<'run> {
    /// The picture in `file`, whose changes go to the directory `scratch`.
    const fn new(run: Run<'run>, scratch: &'run Path, file: PathBuf) -> Self {
        Self {
            run,
            scratch,
            file,
            steps: 0,
        }
    }

    /// The picture of a master as the design spec says it is served: in sRGB
    /// where the file says what its colours are, at 8 bits by the rule `depth`,
    /// over white, and turned as it is viewed.
    ///
    /// The conversion of a colour raises `most`, the furthest a sample may be
    /// from another decoder's.
    ///
    /// # Errors
    ///
    /// libvips does not make the picture, or cannot be run.
    fn as_served(&mut self, depth: Depth, most: &mut u8) -> Result<Raster, Stop> {
        let header = self.header()?;
        if header.fields.contains_key("orientation") {
            self.then("autorot", &[])?;
        }
        let is_deep = header.get("format") == "ushort";
        let is_ink = header.get("interpretation") == "cmyk";
        let has_profile = header.fields.contains_key("icc-profile-data");
        if is_ink {
            *most = CONVERTED_INKS;
        } else if has_profile {
            *most = furthest_converted(is_deep);
        }
        if has_profile && is_ink {
            self.convert_in_one(&["--embedded"], is_deep)?;
        } else if has_profile {
            self.convert(&["--embedded"], is_deep)?;
        }
        self.cut_to_8_bits(depth, if is_deep { u16::MAX } else { 255 })?;
        if is_ink && !has_profile {
            return self.of_plain_inks();
        }
        if matches!(self.header()?.number("bands"), 2 | 4) {
            self.over_white()?;
        }
        self.raster()
    }

    /// Lay the picture over white by its last band, its alpha.
    ///
    /// # Errors
    ///
    /// As [`Self::then`].
    fn over_white(&mut self) -> Result<(), Stop> {
        // Of whole numbers, `flatten` rounds down.
        self.then("cast", &["double"])?;
        self.then("flatten", &["--background", "255", "--max-alpha", "255"])?;
        self.rounded(1.0_f64)
    }

    /// The picture of 8-bit inks that no profile describes: of each of cyan,
    /// magenta and yellow what is left of white, times what black leaves. A
    /// fifth band is alpha, by which that is laid over white.
    ///
    /// # Errors
    ///
    /// As [`Self::then`].
    fn of_plain_inks(&mut self) -> Result<Raster, Stop> {
        let stored = self.file.clone();
        let has_alpha = self.header()?.number("bands") == 5;
        self.then("invert", &[])?;
        let inverted = self.file.clone();
        self.then("extract_band", &["3"])?;
        let black = self.file.to_string_lossy().into_owned();
        self.file = inverted;
        self.then("extract_band", &["0", "--n", "3"])?;
        self.step("multiply", &[&black], &[])?;
        self.rounded(255.0_f64.recip())?;
        if has_alpha {
            self.laid_over_white_by(stored)?;
        }
        self.raster()
    }

    /// Lay the picture over white by the fifth band of `inks`: what it covers of
    /// the picture, and what it does not of white. The files are never one
    /// argument, a list, in which `vips` takes a backslash for an escape.
    ///
    /// # Errors
    ///
    /// As [`Self::then`].
    fn laid_over_white_by(&mut self, inks: PathBuf) -> Result<(), Stop> {
        let light = mem::replace(&mut self.file, inks);
        self.then("extract_band", &["4"])?;
        let alpha = self.file.to_string_lossy().into_owned();
        self.then("invert", &[])?;
        self.then("linear", &["255", "0"])?;
        let white = self.file.to_string_lossy().into_owned();
        self.file = light;
        self.step("multiply", &[&alpha], &[])?;
        self.step("add", &[&white], &[])?;
        self.rounded(255.0_f64.recip())
    }

    /// Convert the picture, of gray or RGB, to sRGB at its own depth, 16 bits
    /// where it `is_deep` and 8 where not, from the colours that `stated` tells
    /// `vips` of.
    ///
    /// Samples of 16 bits are converted in two steps, by way of floats: in one,
    /// libvips takes them from a table of a few colours, and is up to 14 of 255
    /// off. At 8 bits one step is the nearer to exact arithmetic.
    ///
    /// # Errors
    ///
    /// As [`Self::then`].
    fn convert(&mut self, stated: &[&str], is_deep: bool) -> Result<(), Stop> {
        if !is_deep {
            return self.convert_in_one(stated, is_deep);
        }
        self.then("icc_import", stated)?;
        self.then("icc_export", &["--output-profile", "srgb", "--depth", "16"])
    }

    /// The same in one step, which is right for inks at either depth: a profile
    /// of them is a table, and this server too takes them to sRGB by one table
    /// made of it.
    ///
    /// # Errors
    ///
    /// As [`Self::then`].
    fn convert_in_one(&mut self, stated: &[&str], is_deep: bool) -> Result<(), Stop> {
        let depth = if is_deep { "16" } else { "8" };
        self.then(
            "icc_transform",
            &[&["srgb", "--depth", depth], stated].concat(),
        )
    }

    /// Bring samples of which the `largest` is white to 8 bits, by the rule
    /// `depth`.
    ///
    /// # Errors
    ///
    /// As [`Self::then`].
    fn cut_to_8_bits(&mut self, depth: Depth, largest: u16) -> Result<(), Stop> {
        match depth {
            Depth::Nearest => self.rounded(255.0_f64 / f64::from(largest)),
            Depth::HighByte if largest > 255 => self.then("cast", &["uchar", "--shift"]),
            Depth::Eight | Depth::HighByte => Ok(()),
        }
    }

    /// Multiply every sample by `scale`, and round it to the nearest of 8 bits.
    ///
    /// # Errors
    ///
    /// As [`Self::then`].
    fn rounded(&mut self, scale: f64) -> Result<(), Stop> {
        self.then("linear", &[&scale.to_string(), "0.5", "--uchar"])
    }

    /// Change the picture by `operation`, with what follows its two files.
    ///
    /// # Errors
    ///
    /// `vips` refuses the picture, or cannot be run.
    fn then(&mut self, operation: &str, options: &[&str]) -> Result<(), Stop> {
        self.step(operation, &[], options)
    }

    /// Change the picture by `operation`, with `others` between its two files
    /// and `options` after them.
    ///
    /// # Errors
    ///
    /// As [`Self::then`].
    fn step(&mut self, operation: &str, others: &[&str], options: &[&str]) -> Result<(), Stop> {
        self.steps = self.steps.saturating_add(1);
        let made = self.scratch.join(format!("{}.v", self.steps));
        tried(
            self.run,
            Command::new("vips")
                .arg(operation)
                .arg(&self.file)
                .args(others)
                .arg(&made)
                .args(options),
        )?;
        self.file = made;
        Ok(())
    }

    /// What `vipsheader` says of the picture.
    ///
    /// # Errors
    ///
    /// As [`Self::then`].
    fn header(&self) -> Result<Header, Stop> {
        let said = tried(
            self.run,
            Command::new("vipsheader").arg("-a").arg(&self.file),
        )?;
        let fields = said
            .lines()
            .filter_map(|line| line.split_once(": "))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        Ok(Header { fields })
    }

    /// The bytes of the picture's samples, each in the order of this machine.
    ///
    /// # Errors
    ///
    /// As [`Self::then`], or [`Stop::Broken`] where they cannot be read.
    fn samples(&self) -> Result<Vec<u8>, Stop> {
        let samples = self.scratch.join("samples");
        tried(
            self.run,
            Command::new("vips")
                .arg("rawsave")
                .arg(&self.file)
                .arg(&samples),
        )?;
        fs::read(&samples).map_err(|err| Stop::Broken(err.to_string()))
    }

    /// The same as this server's own decoders give them: one of 16 bits, or a
    /// float of 32, has its high byte first.
    ///
    /// # Errors
    ///
    /// As [`Self::samples`].
    #[expect(
        clippy::host_endian_bytes,
        reason = "`vips rawsave` writes a sample of 16 bits, and a float of \
                  32, in the order of the machine, and has no option for another"
    )]
    fn stored(&self) -> Result<Vec<u8>, Stop> {
        let samples = self.samples()?;
        Ok(match self.header()?.get("format") {
            "ushort" => {
                let (pairs, _) = samples.as_chunks();
                pairs
                    .iter()
                    .flat_map(|pair| u16::from_ne_bytes(*pair).to_be_bytes())
                    .collect()
            }
            "float" => {
                let (floats, _) = samples.as_chunks();
                floats
                    .iter()
                    .flat_map(|float| u32::from_ne_bytes(*float).to_be_bytes())
                    .collect()
            }
            _ => samples,
        })
    }

    /// The same as parts of the largest that their depth holds.
    ///
    /// # Errors
    ///
    /// As [`Self::samples`], or [`Stop::Broken`] where the depth is another than
    /// 8 bits, 16, or a float of 32.
    fn read(&self) -> Result<StoredSamples, Stop> {
        let bytes = self.stored()?;
        let (samples, largest): (Vec<f32>, f32) = match self.header()?.get("format") {
            "uchar" => (bytes.into_iter().map(f32::from).collect(), 255.0),
            "ushort" => {
                let pairs = bytes.as_chunks().0.iter().copied();
                (
                    pairs.map(u16::from_be_bytes).map(f32::from).collect(),
                    65_535.0,
                )
            }
            "float" => {
                let floats = bytes.as_chunks().0.iter().copied();
                return Ok(StoredSamples {
                    samples: floats.map(f32::from_be_bytes).collect(),
                    level: 0.0,
                });
            }
            other => {
                return Err(Stop::Broken(format!(
                    "vips gives samples of the kind {other}"
                )));
            }
        };
        Ok(StoredSamples {
            samples: samples.into_iter().map(|sample| sample / largest).collect(),
            level: 1.0 / largest,
        })
    }

    /// The picture, one of 8-bit gray or RGB.
    ///
    /// # Errors
    ///
    /// As [`Self::then`], or [`Stop::Broken`] where the picture is of another
    /// kind: the steps above do not make of it what is served.
    fn raster(&self) -> Result<Raster, Stop> {
        let header = self.header()?;
        let layout = if header.number("bands") == 1 {
            Layout::Gray8
        } else {
            Layout::Rgb8
        };
        Raster::new(
            header.number("width"),
            header.number("height"),
            layout,
            self.samples()?,
        )
        .map_err(|err| Stop::Broken(format!("vips gives neither 8-bit gray nor RGB: {err}")))
    }
}

/// What the vote on a master comes to, where this server makes `here` of it, and
/// a sample may be `most` from another decoder's.
fn verdict(here: &Raster, opinions: &Opinions, most: u8) -> Verdict {
    match opinions {
        Opinions::None(why) => Verdict::Unheard(why.clone()),
        Opinions::One(Opinion { by, answer }) => match answer {
            Err(words) => Verdict::Alone(format!("{by} refuses it: {words}")),
            Ok(theirs) => difference(("here", here), (by, theirs), most)
                .map_or(Verdict::Agreed, Verdict::Finding),
        },
        Opinions::Two(one, other) => match (&one.answer, &other.answer) {
            (Err(first), Err(second)) => Verdict::Finding(format!(
                "served here, and {} refuses it: {first}; {} refuses it: {second}",
                one.by, other.by
            )),
            (Err(words), Ok(_)) => {
                Verdict::Undecided(format!("{} alone refuses it: {words}", one.by))
            }
            (Ok(_), Err(words)) => {
                Verdict::Undecided(format!("{} alone refuses it: {words}", other.by))
            }
            (Ok(first), Ok(second)) => {
                if let Some(apart) = difference((one.by, first), (other.by, second), most) {
                    return Verdict::Undecided(apart);
                }
                difference(("here", here), (one.by, first), most)
                    .or_else(|| difference(("here", here), (other.by, second), most))
                    .map_or(Verdict::Agreed, Verdict::Finding)
            }
        },
    }
}

/// How two pictures differ, each with who makes it: in size, or at the first
/// pixel with a sample more than `most` apart. Gray is compared as the RGB it
/// stands for.
fn difference(
    (by, picture): (&str, &Raster),
    (by_other, other): (&str, &Raster),
    most: u8,
) -> Option<String> {
    let size = (picture.width(), picture.height());
    let other_size = (other.width(), other.height());
    if size != other_size {
        return Some(format!(
            "{}×{} pixels {by}, {}×{} {by_other}",
            size.0, size.1, other_size.0, other_size.1
        ));
    }
    let places = (0..size.1).flat_map(|y| (0..size.0).map(move |x| (x, y)));
    let (samples, others) = (rgb(picture), rgb(other));
    let pixels = samples
        .as_chunks::<3>()
        .0
        .iter()
        .zip(others.as_chunks::<3>().0);
    let ((x, y), (pixel, other_pixel)) = places.zip(pixels).find(|(_, (one, two))| {
        one.iter()
            .zip(*two)
            .any(|(sample, against)| sample.abs_diff(*against) > most)
    })?;
    Some(format!(
        "the pixel at {x},{y} is {pixel:?} {by}, {other_pixel:?} {by_other}"
    ))
}

/// The samples of `picture` as RGB.
fn rgb(picture: &Raster) -> Cow<'_, [u8]> {
    match picture.layout() {
        Layout::Gray8 => picture.data().iter().flat_map(|gray| [*gray; 3]).collect(),
        Layout::Rgb8 | _ => Cow::Borrowed(picture.data()),
    }
}

#[cfg(test)]
mod tests {
    use core::cell::{Cell, RefCell};

    use iiif_core::codec::simple::stored_samples_of_a_png;

    use super::*;
    use crate::{failed, line, link, output, platform, printed, repository};

    /// A gray picture of two pixels.
    fn gray(samples: [u8; 2]) -> Raster {
        Raster::new(2, 1, Layout::Gray8, samples.to_vec()).expect("two samples are two pixels")
    }

    /// The answer of the program `by`.
    fn by(by: &'static str, answer: Result<[u8; 2], &str>) -> Opinion {
        Opinion {
            by,
            answer: answer.map(gray).map_err(str::to_owned),
        }
    }

    /// The vote where this server makes `ours`, and `one` and `two` are the
    /// answers of two references.
    fn of_two(ours: [u8; 2], one: Result<[u8; 2], &str>, two: Result<[u8; 2], &str>) -> Verdict {
        let references = Opinions::Two(by("one", one), by("two", two));
        verdict(&gray(ours), &references, 1)
    }

    /// The vote where this server makes `ours`, and one reference `answer`.
    fn of_one(ours: [u8; 2], answer: Result<[u8; 2], &str>) -> Verdict {
        verdict(&gray(ours), &Opinions::One(by("one", answer)), 1)
    }

    #[test]
    fn two_references_that_agree_with_this_server_agree() {
        assert_eq!(of_two([5, 9], Ok([5, 9]), Ok([5, 9])), Verdict::Agreed);
        assert_eq!(of_two([5, 9], Ok([5, 10]), Ok([5, 9])), Verdict::Agreed);
    }

    #[test]
    fn a_picture_two_references_do_not_make_is_a_finding() {
        assert_eq!(
            of_two([5, 9], Ok([5, 11]), Ok([5, 11])),
            Verdict::Finding("the pixel at 1,0 is [9, 9, 9] here, [11, 11, 11] one".to_owned())
        );
        // One is within the bound, and the other is not.
        assert_eq!(
            of_two([5, 9], Ok([5, 10]), Ok([5, 11])),
            Verdict::Finding("the pixel at 1,0 is [9, 9, 9] here, [11, 11, 11] two".to_owned())
        );
    }

    #[test]
    fn a_master_two_references_refuse_is_a_finding() {
        assert_eq!(
            of_two([5, 9], Err("no palette"), Err("bad box")),
            Verdict::Finding(
                "served here, and one refuses it: no palette; two refuses it: bad box".to_owned()
            )
        );
    }

    #[test]
    fn a_master_of_which_no_reference_has_an_opinion_is_said_with_the_reason() {
        assert_eq!(
            verdict(&gray([5, 9]), &Opinions::None("no tool".to_owned()), 1),
            Verdict::Unheard("no tool".to_owned())
        );
    }

    #[test]
    fn a_reference_without_an_opinion_leaves_the_other_to_judge_alone() {
        let silent = |why: &str| Reply::Silence(why.to_owned());
        let speaks = || Reply::Opinion(by("one", Ok([5, 11])));
        let finding =
            Verdict::Finding("the pixel at 1,0 is [9, 9, 9] here, [11, 11, 11] one".to_owned());
        for opinions in [
            speaks().alone(),
            speaks().beside(silent("no tool")),
            silent("no tool").beside(speaks()),
        ] {
            assert_eq!(verdict(&gray([5, 9]), &opinions, 1), finding);
        }
        for (opinions, why) in [
            (silent("no tool").alone(), "no tool"),
            (
                silent("no tool").beside(silent("no format")),
                "no tool; no format",
            ),
        ] {
            assert_eq!(
                verdict(&gray([5, 9]), &opinions, 1),
                Verdict::Unheard(why.to_owned())
            );
        }
    }

    #[test]
    fn two_references_that_differ_give_no_verdict() {
        assert_eq!(
            of_two([5, 9], Ok([5, 9]), Ok([7, 9])),
            Verdict::Undecided("the pixel at 0,0 is [5, 5, 5] one, [7, 7, 7] two".to_owned())
        );
        assert_eq!(
            of_two([5, 9], Err("too odd"), Ok([5, 9])),
            Verdict::Undecided("one alone refuses it: too odd".to_owned())
        );
        assert_eq!(
            of_two([5, 9], Ok([5, 9]), Err("too odd")),
            Verdict::Undecided("two alone refuses it: too odd".to_owned())
        );
    }

    #[test]
    fn one_reference_that_agrees_agrees() {
        assert_eq!(of_one([5, 9], Ok([4, 10])), Verdict::Agreed);
    }

    #[test]
    fn a_picture_one_reference_does_not_make_is_a_finding() {
        assert_eq!(
            of_one([5, 9], Ok([5, 7])),
            Verdict::Finding("the pixel at 1,0 is [9, 9, 9] here, [7, 7, 7] one".to_owned())
        );
    }

    #[test]
    fn a_master_the_one_reference_refuses_has_one_opinion() {
        assert_eq!(
            of_one([5, 9], Err("too odd")),
            Verdict::Alone("one refuses it: too odd".to_owned())
        );
    }

    #[test]
    fn pictures_are_compared_by_size_and_then_by_every_sample_as_rgb() {
        let colour = |samples: [u8; 6]| {
            Raster::new(2, 1, Layout::Rgb8, samples.to_vec()).expect("two pixels")
        };
        let of =
            |picture: &Raster, other: &Raster| difference(("here", picture), ("there", other), 0);
        assert_eq!(of(&gray([5, 9]), &colour([5, 5, 5, 9, 9, 9])), None);
        assert_eq!(
            of(&gray([5, 9]), &colour([5, 5, 5, 9, 9, 8])),
            Some("the pixel at 1,0 is [9, 9, 9] here, [9, 9, 8] there".to_owned())
        );
        let turned = Raster::new(1, 2, Layout::Gray8, vec![5, 9]).expect("two pixels");
        assert_eq!(
            of(&gray([5, 9]), &turned),
            Some("2×1 pixels here, 1×2 there".to_owned())
        );
        assert_eq!(
            of(
                &turned,
                &Raster::new(1, 2, Layout::Gray8, vec![5, 8]).expect("two pixels")
            ),
            Some("the pixel at 0,1 is [9, 9, 9] here, [8, 8, 8] there".to_owned())
        );
    }

    /// The first page of `master`.
    fn first_of(master: &[u8]) -> Page {
        *pages_of(master).first().expect("there is one at least")
    }

    #[test]
    fn a_tiff_has_a_page_for_each_image_that_is_not_reduced() {
        let read = |name| fs::read(repository("tests/fixtures").join(name)).expect("committed");
        let page = |number, image, directory| Page {
            number: NonZero::new(number),
            image,
            directory,
        };
        let two = read("two_pages.tif");
        let pages = <[Page; 2]>::try_from(pages_of(&two)).expect("two pages");
        assert_eq!(pages, [page(1, 0, 0xC66), page(2, 3, 0x1D86)]);
        assert_eq!(pages.map(|each| each.to_string()), ["/1", "/2"]);
        // Each by its own tags: RGB, and black at zero.
        assert_eq!(
            pages.map(|each| tag(&two, each.directory, 262)),
            [Some(2), Some(1)]
        );
        for name in ["rgb_pyramid.tif", "layout_bigtiff_be.tif"] {
            let master = read(name);
            let [whole] = <[Page; 1]>::try_from(pages_of(&master)).expect("one page");
            assert_eq!((whole.number, whole.image), (None, 0), "{name}");
            assert!(whole.directory > 0, "{name}");
            assert_eq!(whole.to_string(), "");
        }
        assert_eq!(pages_of(&read("rgb_plain.png")).len(), 1);
    }

    /// A page may say that it is one, or a mask, and an image that is reduced
    /// may say more than that.
    #[test]
    fn an_image_is_reduced_by_the_lowest_bit_of_its_kind_alone() {
        for (kind, is_a_page) in [(0, true), (1, false), (2, true), (3, false), (4, true)] {
            // A directory of no entries, and then one that states the kind.
            let mut file = b"MM\0\x2A\0\0\0\x08\0\0\0\0\0\x0E".to_vec();
            file.extend(b"\0\x01\0\xFE\0\x04\0\0\0\x01\0\0\0");
            file.push(kind);
            file.extend([0; 4]);
            let pages: &[_] = if is_a_page {
                &[(0, 8), (1, 14)]
            } else {
                &[(0, 8)]
            };
            assert_eq!(Tiff(&file).pages(), pages, "{kind}");
        }
    }

    #[test]
    fn a_chain_of_directories_that_leads_back_ends_there() {
        // One directory of no entries, and after it its own place.
        let looped = b"MM\0\x2A\0\0\0\x08\0\0\0\0\0\x08";
        assert_eq!(Tiff(looped).pages(), [(0, 8)]);
        let apart = b"MM\0\x2A\0\0\0\x08\0\0\0\0\0\x0E\0\0\0\0\0\x08";
        assert_eq!(Tiff(apart).pages(), [(0, 8), (1, 14)]);
        // The start of a TIFF alone makes one.
        assert_eq!(Tiff(b"MM\0\x2B").pages(), []);
        assert_eq!(Tiff(b"MM\0\x2C\0\0\0\x08\0\0\0\0\0\0").pages(), []);
        assert_eq!(Tiff(b"IM\0\x2A\0\0\0\x08\0\0\0\0\0\0").pages(), []);
    }

    /// What the vote holds of the fixture `name`, after its kind.
    fn facts(name: &str) -> (MasterKind, Facts) {
        let path = repository("tests/fixtures").join(name);
        let file = File::open(&path).expect("committed");
        let kind = open_master(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
            .expect("it is a master")
            .kind();
        let master = fs::read(path).expect("committed");
        (
            kind,
            facts_of(kind, &master, first_of(&master)).expect("it is held"),
        )
    }

    #[test]
    fn a_master_is_of_one_kind_and_its_header_says_how_it_is_coded() {
        for (name, kind, is_lossless, is_luma_and_chroma) in [
            ("jp2_gray.jp2", MasterKind::Jp2, true, false),
            ("jp2_lossy.jp2", MasterKind::Jp2, false, false),
            ("jp2_subsampled.jp2", MasterKind::Jp2, false, true),
            ("jp2_subsampled_corner_2_2.jp2", MasterKind::Jp2, true, true),
            ("jp2_half_sampled.jp2", MasterKind::Jp2, true, false),
            ("layout_lzw.tif", MasterKind::Tiff, true, false),
            ("layout_bigtiff_be.tif", MasterKind::Tiff, true, false),
            ("layout_bigtiff_le.tif", MasterKind::Tiff, true, false),
            ("jpeg_tiff_ycbcr420.tif", MasterKind::Tiff, false, true),
            ("jpeg_tiff_progressive.tif", MasterKind::Tiff, false, true),
            ("jpeg_tiff_lossless_gray.tif", MasterKind::Tiff, true, false),
            ("jpeg_tiff_lossless_rgb.tif", MasterKind::Tiff, true, false),
            ("rgb_plain.jpg", MasterKind::Jpeg, false, true),
            ("rgb_progressive.jpg", MasterKind::Jpeg, false, true),
            ("rgb_arithmetic.jpg", MasterKind::Jpeg, false, true),
            (
                "rgb_arithmetic_progressive.jpg",
                MasterKind::Jpeg,
                false,
                true,
            ),
            ("lossless_rgb.jpg", MasterKind::Jpeg, true, false),
            ("cut_lossless_gray.jpg", MasterKind::Jpeg, true, false),
            ("rgb_plain.png", MasterKind::Png, true, false),
            ("rgb_plain.gif", MasterKind::Gif, true, false),
            ("rgb_plain.webp", MasterKind::Webp, true, false),
            ("rgb_plain.bmp", MasterKind::Bmp, true, false),
            ("rgb_plain.ppm", MasterKind::Pnm, true, false),
            ("gray_libjpeg.pgm", MasterKind::Pnm, true, false),
            (
                "j2k_lossless.j2c",
                MasterKind::Jpeg2000Codestream,
                true,
                false,
            ),
            (
                "htj2k_lossless.jhc",
                MasterKind::Htj2kCodestream,
                true,
                false,
            ),
            ("htj2k_lossless.jph", MasterKind::Jph, true, false),
            ("rgb_plain.jxl", MasterKind::JpegXl, false, false),
        ] {
            let (found, held) = facts(name);
            assert_eq!(
                (found, held.is_lossless, held.is_luma_and_chroma),
                (kind, is_lossless, is_luma_and_chroma),
                "{name}"
            );
        }
    }

    #[test]
    fn the_depth_of_a_master_follows_from_its_kind() {
        for (name, depth) in [
            ("jp2_gray.jp2", Depth::Nearest),
            ("layout_lzw.tif", Depth::HighByte),
            ("rgb_plain.jpg", Depth::Eight),
            ("rgb_plain.png", Depth::HighByte),
            ("rgb_plain.gif", Depth::Eight),
            ("rgb_plain.webp", Depth::Eight),
            ("rgb_plain.bmp", Depth::Eight),
            ("rgb_plain.ppm", Depth::HighByte),
            ("j2k_lossless.j2c", Depth::Nearest),
            ("htj2k_lossless.jhc", Depth::Nearest),
            ("htj2k_lossless.jph", Depth::Nearest),
            ("rgb_plain.jxl", Depth::HighByte),
        ] {
            let (_, held) = facts(name);
            assert_eq!(held.depth, depth, "{name}");
        }
    }

    #[test]
    fn a_tiff_in_a_compression_nothing_is_held_of_is_an_error_that_names_it() {
        // Zstandard's.
        let zstd = b"MM\0\x2A\0\0\0\x08\0\x01\x01\x03\0\x03\0\0\0\x01\xC3\x50\0\0";
        assert_eq!(
            facts_of(MasterKind::Tiff, zstd, first_of(zstd)),
            Err("the vote holds nothing of a TIFF of compression 50000".to_owned())
        );
    }

    #[test]
    fn a_tiff_of_webp_is_lossless_where_each_of_its_tiles_is() {
        for (codings, is_lossless) in [
            (&[b"VP8L"][..], true),
            (&[b"VP8L", b"VP8L"], true),
            (&[b"VP8 "], false),
            (&[b"VP8L", b"VP8 "], false),
            (&[], false),
        ] {
            let mut file = b"MM\0\x2A\0\0\0\x08\0\x01\x01\x03\0\x03\0\0\0\x01\xC3\x51\0\0".to_vec();
            for coding in codings {
                file.extend(b"RIFF\x08\0\0\0WEBP");
                file.extend(*coding);
            }
            let facts = facts_of(MasterKind::Tiff, &file, first_of(&file)).expect("it is held");
            assert_eq!(facts.is_lossless, is_lossless, "{codings:?}");
        }
    }

    /// A JPEG of this `marker`'s process that ends after its frame header.
    fn cut_jpeg(marker: u8) -> [u8; 16] {
        [
            0xFF, 0xD8, 0xFF, marker, 0, 0x0B, 8, 0, 0x10, 0, 0x10, 1, 1, 0x11, 0, 0,
        ]
    }

    /// A tag of numbers in a TIFF, whose `kind` is 3, 4 or 16 for those of 16, 32
    /// or 64 bits.
    struct Places {
        is_big: bool,
        tag: u16,
        kind: u16,
        /// How many bytes the places are too far on.
        past: usize,
    }

    impl Places {
        /// A big-endian TIFF in JPEG, whose tiles or strips are JPEGs of the
        /// processes of these `markers`, and this tag says where they are.
        fn file(&self, markers: &[u8]) -> Vec<u8> {
            let word = |number: usize, wide: usize| {
                let digits = u64::try_from(number).expect("it fits").to_be_bytes();
                digits
                    .get(8_usize.saturating_sub(wide)..)
                    .expect("8 at the most")
                    .to_vec()
            };
            let (start, count, room): (&[u8], _, _) = if self.is_big {
                (b"MM\0\x2B\0\x08\0\0", 8, 8)
            } else {
                (b"MM\0\x2A", 2, 4)
            };
            let wide = match self.kind {
                3 => 2,
                4 => 4,
                _ => 8,
            };
            let mut file = [start, &word(0, room)].concat();
            let mut places = Vec::new();
            for marker in markers {
                places.extend(word(file.len().saturating_add(self.past), wide));
                file.extend(cut_jpeg(*marker));
            }
            let mut value = if places.len() > room {
                word(file.len(), room)
            } else {
                places.clone()
            };
            value.resize(room, 0);
            file.extend(places);
            let directory = word(file.len(), room);
            let mut jpeg = vec![0, 7];
            jpeg.resize(room, 0);
            let mut entries = [
                (259, 3, 1, jpeg),
                (self.tag, self.kind, markers.len(), value),
            ];
            entries.sort_unstable();
            file.extend(word(entries.len(), count));
            for (tag, kind, number, held) in entries {
                file.extend(tag.to_be_bytes());
                file.extend(kind.to_be_bytes());
                file.extend(word(number, room));
                file.extend(held);
            }
            file.extend(word(0, room));
            file.splice(start.len()..start.len().saturating_add(room), directory);
            file
        }
    }

    #[test]
    fn a_tiff_of_jpeg_is_lossless_where_each_of_its_tiles_is() {
        for (markers, is_lossless) in [
            (&[0xC3][..], true),
            (&[0xC3, 0xC3], true),
            (&[0xC3, 0xC3, 0xC3], true),
            (&[0xC3, 0xC3, 0xC0], false),
            (&[0xC2], false),
        ] {
            for (is_big, kind) in [(false, 3), (false, 4), (true, 3), (true, 4), (true, 16)] {
                for tag in [273, 324] {
                    let places = Places {
                        is_big,
                        tag,
                        kind,
                        past: 0,
                    };
                    let file = places.file(markers);
                    let facts =
                        facts_of(MasterKind::Tiff, &file, first_of(&file)).expect("it is held");
                    assert_eq!(
                        facts.is_lossless, is_lossless,
                        "{markers:X?} by tag {tag} of kind {kind}, big: {is_big}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_tiff_whose_tiles_are_not_found_is_not_held_to_be_lossless() {
        for (what, tag, kind, past) in [
            ("no such tag", 256, 4, 0),
            ("places that are no numbers", 324, 5, 0),
            ("places past the end", 324, 4, 4096),
        ] {
            let places = Places {
                is_big: false,
                tag,
                kind,
                past,
            };
            let file = places.file(&[0xC3]);
            let facts = facts_of(MasterKind::Tiff, &file, first_of(&file)).expect("it is held");
            assert!(!facts.is_lossless, "{what}");
        }
    }

    #[test]
    fn a_picture_is_held_to_0_only_where_nothing_rounds_it() {
        for (name, most) in [
            ("jp2_gray.jp2", 0),
            ("jp2_lossy.jp2", 1),
            ("jp2_subsampled_corner_2_2.jp2", 1),
            ("rgb_plain.jpg", 1),
            ("lossless_rgb.jpg", 0),
            ("jpeg_tiff_progressive.tif", 1),
            ("jpeg_tiff_lossless_gray.tif", 0),
            ("jpeg_tiff_lossless_rgb.tif", 0),
        ] {
            let (_, held) = facts(name);
            assert_eq!(held.most(), most, "{name}");
        }
    }

    #[test]
    fn a_jp2_is_luma_and_chroma_by_its_colour_box_or_by_its_sampling() {
        let boxed = |colour: &[u8], samplings: &[u8]| {
            [
                b"\0\0\0\x0CjP  \r\n\x87\n\0\0\0\x0Fcolr",
                colour,
                b"\0\0\0\0jp2c\xFF\x4F\xFF\x51\0\x2F",
                &[0; 36],
                samplings,
            ]
            .concat()
        };
        let even = b"\x07\x01\x01\x07\x01\x01\x07\x01\x01";
        let sycc = b"\x01\0\0\0\0\0\x12";
        let srgb = b"\x01\0\0\0\0\0\x10";
        for (colour, samplings, expected) in [
            (sycc, even, true),
            (srgb, even, false),
            // Another method's bytes are not an enumerated colour space.
            (b"\x02\0\0\0\0\0\x12", even, false),
            (srgb, b"\x07\x01\x01\x07\x02\x01\x07\x02\x01", true),
            (srgb, b"\x07\x01\x01\x07\x01\x01\x07\x01\x02", true),
        ] {
            assert_eq!(
                is_a_jp2_of_luma_and_chroma(&boxed(colour, samplings)),
                expected,
                "{colour:?} {samplings:?}"
            );
        }
    }

    #[test]
    fn a_jpeg_is_luma_and_chroma_by_its_marker_or_by_its_process() {
        let adobe =
            |transform: u8| [&b"\xFF\xEE\0\x0EAdobe\0\x64\0\0\0\0"[..], &[transform]].concat();
        let jfif = b"\xFF\xE0\0\x07JFIF\0".to_vec();
        // Such a segment without the name says nothing.
        let other = b"\xFF\xE0\0\x07JFXX\0".to_vec();
        for (marker, process, components, expected) in [
            (adobe(1), 0xC0, 3, true),
            (adobe(0), 0xC0, 3, false),
            (adobe(2), 0xC0, 4, true),
            (jfif.clone(), 0xC3, 3, true),
            (jfif, 0xC0, 1, false),
            (other, 0xC3, 3, false),
            (Vec::new(), 0xC0, 3, true),
            (Vec::new(), 0xC3, 3, false),
        ] {
            let sampled = vec![0x11; components];
            let jpeg = jpeg_of(&marker, process, &sampled);
            assert_eq!(
                is_a_jpeg_of_luma_and_chroma(&jpeg),
                expected,
                "{marker:?} {process:#X} {components}"
            );
        }
    }

    /// The headers of a JPEG of two pixels in a row, with the bytes `before` its
    /// frame, whose components have these samplings.
    fn jpeg_of(before: &[u8], process: u8, samplings: &[u8]) -> Vec<u8> {
        let count = u8::try_from(samplings.len()).expect("they are few");
        let length = count.saturating_mul(3).saturating_add(8);
        let listed: Vec<_> = (1..)
            .zip(samplings)
            .flat_map(|(name, sampling)| [name, *sampling, 0])
            .collect();
        let frame = [0xFF, process, 0, length, 8, 0, 1, 0, 2, count];
        // A Huffman table's marker lies among those of the frames.
        [b"\xFF\xD8", before, b"\xFF\xC4\0\x02", &frame, &listed].concat()
    }

    #[test]
    fn a_component_is_at_full_size_where_none_is_sampled_more() {
        for (samplings, at_full_size) in [
            (&[0x22][..], &[true][..]),
            (&[0x11, 0x11, 0x11], &[true, true, true]),
            (&[0x22, 0x22, 0x22], &[true, true, true]),
            (&[0x22, 0x11, 0x11], &[true, false, false]),
            (&[0x21, 0x21, 0x11], &[true, true, false]),
            (&[0x22, 0x21, 0x12], &[true, false, false]),
            (&[0x21, 0x12, 0x22, 0x11], &[false, false, true, false]),
        ] {
            let jpeg = jpeg_of(b"", 0xC0, samplings);
            let header = frame(&jpeg).expect("it has one");
            assert_eq!(header.at_full_size(), at_full_size, "{samplings:X?}");
        }
    }

    #[test]
    fn components_are_held_at_full_size_alone_and_exactly_without_loss() {
        let of = |process, samplings: &[u8], ours: &[u8], theirs: &[u8]| {
            let jpeg = jpeg_of(b"", process, samplings);
            frame(&jpeg).expect("it has one").difference(ours, theirs)
        };
        let said = |words: &str| Some(words.to_owned());
        assert_eq!(of(0xC0, &[0x11], &[5, 9], &[4, 10]), None);
        assert_eq!(
            of(0xC0, &[0x11], &[5, 9], &[4, 11]),
            said("component 1 at 1,0 is 9 here, 11 libjpeg")
        );
        for process in [0xC3, 0xC7, 0xCB, 0xCF] {
            assert_eq!(of(process, &[0x11], &[5, 9], &[5, 9]), None);
            assert_eq!(
                of(process, &[0x11], &[5, 9], &[4, 9]),
                said("component 1 at 0,0 is 5 here, 4 libjpeg")
            );
        }
        let halved = [0x21, 0x11, 0x21];
        let ours = [1, 2, 3, 4, 5, 6];
        assert_eq!(of(0xC2, &halved, &ours, &[1, 99, 3, 4, 99, 6]), None);
        assert_eq!(
            of(0xC2, &halved, &ours, &[1, 99, 3, 4, 99, 8]),
            said("component 3 at 1,0 is 6 here, 8 libjpeg")
        );
        // The third pixel begins the second row.
        assert_eq!(
            of(0xC0, &[0x11], &[5, 9, 7], &[5, 9, 3]),
            said("component 1 at 0,1 is 7 here, 3 libjpeg")
        );
        assert_eq!(
            of(0xC0, &[0x11], &[5, 9], &[5]),
            said("2 samples here, 1 libjpeg")
        );
    }

    #[test]
    fn the_headers_of_a_jpeg_are_read_past_stray_bytes_and_up_to_its_scan() {
        let found = |before: &[u8]| frame(&jpeg_of(before, 0xC1, &[0x11])).map(|own| own.marker);
        for before in [
            &b""[..],
            b"\0\0\0",
            b"\xFF",
            b"\xFF\xFF",
            b"\xFF\0",
            b"\xFF\xFE\0\x04\xFF\xC0",
        ] {
            assert_eq!(found(before), Some(0xC1), "{before:?}");
        }
        assert_eq!(found(b"\xFF\xDA\0\x02"), None);
    }

    /// Each pair of what the two may say, and what is printed of it.
    #[test]
    fn a_jpeg_is_judged_by_what_each_of_its_two_judges_says() {
        let of = |by: &str| {
            [
                Say::Agrees,
                Say::Differs(format!("{by} differs")),
                Say::NoOpinion(format!("{by} has none")),
                Say::Refuses(format!("{by} refuses")),
            ]
        };
        let finding = |words: &str| Verdict::Finding(words.to_owned());
        let without = |words: &str| Verdict::AgreedWithout(words.to_owned());
        let undecided = |words: &str| Verdict::Undecided(words.to_owned());
        let expected = [
            (2, Verdict::Agreed),
            (2, finding("b differs")),
            (1, without("b has none")),
            (1, undecided("b refuses")),
            (2, finding("a differs")),
            (2, finding("served here, and a differs; b differs")),
            (1, finding("served here, and a differs; b has none")),
            (1, finding("served here, and a differs; b refuses")),
            (1, without("a has none")),
            (1, finding("served here, and a has none; b differs")),
            (0, finding("served here, and a has none; b has none")),
            (0, finding("served here, and a has none; b refuses")),
            (1, undecided("a refuses")),
            (1, finding("served here, and a refuses; b differs")),
            (0, finding("served here, and a refuses; b has none")),
            (0, finding("served here, and a refuses; b refuses")),
        ];
        let found: Vec<_> = of("a")
            .iter()
            .flat_map(|stored| of("b").map(|served| verdict_on_a_jpeg(stored.clone(), served)))
            .collect();
        assert_eq!(found, expected);
    }

    /// Of each depth, what libvips stores of a picture of two samples is read as
    /// parts of the largest that it holds.
    #[test]
    fn what_libvips_stores_is_read_with_its_depth() {
        let scratch = TempDir::new().expect("a scratch directory");
        let at = |name: &str| scratch.path().join(name);
        fs::write(at("two.pgm"), b"P5\n2 1\n255\n\x33\xFF").expect("a file");
        fs::write(at("deep.pgm"), b"P5\n2 1\n65535\n\x33\x33\xFF\xFF").expect("a file");
        let read = |name: &str| read_by_libvips(&output, &at(name));
        let of = |level| StoredSamples {
            samples: vec![0.2, 1.0],
            level,
        };
        assert_eq!(read("two.pgm"), Ok(of(1.0 / 255.0)));
        assert_eq!(read("deep.pgm"), Ok(of(1.0 / 65_535.0)));
        for (format, name, expected) in [
            (
                "float",
                "float.v",
                Ok(StoredSamples {
                    samples: vec![51.0, 255.0],
                    level: 0.0,
                }),
            ),
            (
                "double",
                "double.v",
                Err(Stop::Broken(
                    "vips gives samples of the kind double".to_owned(),
                )),
            ),
        ] {
            let mut cast = Command::new("vips");
            cast.arg("cast")
                .arg(at("two.pgm"))
                .arg(at(name))
                .arg(format);
            let ran = output(&mut cast).expect("vips runs");
            assert!(ran.status.success(), "{ran:?}");
            assert_eq!(read(name), expected, "{format}");
        }
    }

    #[test]
    fn a_judge_of_components_that_cannot_be_asked_says_nothing() {
        for (stored, expected) in [
            (Ok(None), Ok(Say::Agrees)),
            (
                Ok(Some("apart".to_owned())),
                Ok(Say::Differs("apart".to_owned())),
            ),
            (
                Err(Stop::Failed("too odd".to_owned())),
                Ok(Say::Refuses("libjpeg refuses it: too odd".to_owned())),
            ),
            (
                Err(Stop::Broken("no uv".to_owned())),
                Err("no uv".to_owned()),
            ),
        ] {
            assert_eq!(of_the_components(stored), expected);
        }
    }

    /// `vips` may read a file and then fail at a step of its picture.
    #[test]
    fn a_jpeg_that_libvips_gives_no_picture_of_is_refused_by_it() {
        let path = repository("tests/fixtures/gray_plain.jpg");
        let master = fs::read(&path).expect("committed");
        let page = first_of(&master);
        let held = facts_of(MasterKind::Jpeg, &master, page).expect("it is held");
        let of = |failing: &str| {
            let run = |command: &mut Command| {
                if line(command).starts_with(failing) {
                    return Ok(failed("no room"));
                }
                output(command)
            };
            of_the_picture(&run, (&path, page), held, &gray([5, 9])).expect("it is asked")
        };
        assert_eq!(
            of("vips copy"),
            Say::Refuses("vips refuses it: no room".to_owned())
        );
        assert_eq!(
            of("vipsheader"),
            Say::Refuses("vips reads it and gives no picture: no room".to_owned())
        );
        assert_eq!(
            of("nothing"),
            Say::Differs("2×1 pixels here, 203×149 vips".to_owned())
        );
    }

    /// The file is of 512×384 pixels, each of three samples of 16 bits.
    #[test]
    fn stored_samples_are_held_to_those_of_libvips_byte_for_byte() {
        let path = repository("tests/fixtures/layout_rgb16.png");
        let png = fs::read(&path).expect("committed");
        let ours = stored_samples_of_a_png(&png).expect("it decodes");
        assert_eq!(samples_apart(&output, &path, &ours), Ok(None));

        let mut changed = ours.clone();
        let low = changed.get_mut(5).expect("it has three samples");
        let theirs = *low;
        *low ^= 1;
        let here = *low;
        assert_eq!(
            samples_apart(&output, &path, &changed),
            Ok(Some(format!(
                "byte 5 of the samples is {here} here, {theirs} vips"
            )))
        );
        assert_eq!(
            samples_apart(&output, &path, ours.split_at(1024).0),
            Ok(Some("1024 bytes of samples here, 1179648 vips".to_owned()))
        );
    }

    #[test]
    fn a_judge_of_stored_samples_that_refuses_the_file_is_told_from_one_that_cannot_be_asked() {
        let path = repository("tests/fixtures/rgb_plain.png");
        assert_eq!(
            samples_apart(&|_| Ok(failed("no room")), &path, &[]),
            Err(Stop::Failed("no room".to_owned()))
        );
        assert_eq!(
            samples_apart(&|_| Err("no such program".to_owned()), &path, &[]),
            Err(Stop::Broken("no such program".to_owned()))
        );
    }

    #[test]
    fn an_adobe_segment_of_version_0_is_given_one_and_no_other_byte_is_changed() {
        let none = b"\xFF\xEE\0\x0EAdobe\0\0\0\0\0\0\x02";
        let one = b"\xFF\xEE\0\x0EAdobe\0\x64\0\0\0\0\x02";
        let around = |segment: &[u8]| [b"\xFF\xD8", segment, b"..", segment, b"Adobe\0\0"].concat();
        assert_eq!(versioned(&around(none)), around(one));
        assert_eq!(versioned(&around(one)), around(one));
        // The software refuses the first and decodes the second.
        let master = fs::read(repository("tests/fixtures/lossless_rgb.jpg")).expect("committed");
        let at = master
            .array_windows()
            .position(|run| run == b"Adobe\0\x64")
            .expect("it has an Adobe segment");
        let mut unversioned = master;
        *unversioned
            .get_mut(at.saturating_add(6))
            .expect("it is in the segment") = 0;
        assert_eq!(components_apart(&output, &unversioned), Ok(None));
    }

    #[test]
    fn a_refusal_is_told_from_a_failure_to_ask() {
        let read =
            |name: &str| fs::read(repository("tests/fixtures").join(name)).expect("committed");
        let whole = read("gray_plain.jpg");
        let refusal = |run: Run<'_>| components_apart(run, &whole).expect_err("it is not judged");
        assert_eq!(
            refusal(&|_| Ok(printed("libjpeg error code '-1038'\n"))),
            Stop::Failed("libjpeg error code '-1038'".to_owned())
        );
        assert_eq!(
            refusal(&|_| Ok(failed("no such package"))),
            Stop::Broken(crate::failure_of("uv", "no such package"))
        );
        // The statements print why, and do not fail.
        let scratch = TempDir::new().expect("a scratch directory");
        let empty = scratch.path().join("empty.jpg");
        fs::write(&empty, b"\xFF\xD8\xFF\xD9").expect("it is written");
        let said = value_of_the_statements(&empty, &scratch.path().join("components"));
        assert!(said.starts_with("libjpeg error code"), "{said}");
    }

    /// What the statements print of the file `read`.
    fn value_of_the_statements(read: &Path, written: &Path) -> String {
        crate::value(
            &output,
            Command::new("uv")
                .args(["run", "--locked", "--project"])
                .arg(repository("tools/jpeg-reference"))
                .args(["python", "-c", COMPONENTS])
                .args([read, written]),
        )
        .expect("they run to their end")
    }

    /// JPEG masters of each kind: gray, luma and chroma at full size and
    /// subsampled, inks, and one whose profile converts its colours.
    ///
    /// # Errors
    ///
    /// One cannot be made.
    fn jpegs_of_each_kind(fixtures: &Path) -> Result<(), String> {
        copied(
            &["gray_plain.jpg", "rgb_plain.jpg", "rgb_progressive.jpg"],
            fixtures,
        )?;
        let source = repository("tests/fixtures/rgb_plain.png");
        for (operation, name, options) in [
            (
                "icc_export",
                "inks.jpg[keep=none]",
                &["--output-profile", "cmyk"][..],
            ),
            (
                "icc_transform",
                "wide.jpg",
                &["p3", "--input-profile", "srgb"],
            ),
        ] {
            run_well(
                Command::new("vips")
                    .arg(operation)
                    .arg(&source)
                    .arg(fixtures.join(name))
                    .args(options),
            )?;
        }
        Ok(())
    }

    /// The vote on [`jpegs_of_each_kind`], where `change` is made to the
    /// components that the reference software writes, given this server's, and
    /// libvips refuses every file unless it `is_beside`.
    fn after_a_change(is_beside: bool, change: impl Fn(&[u8], &mut [u8])) -> Findings {
        let root = planted(jpegs_of_each_kind).expect("a repository");
        let run = |command: &mut Command| {
            if command.get_program() == "vips" && !is_beside {
                return Ok(failed("not a picture"));
            }
            let ran = output(command)?;
            let mut files = command
                .get_args()
                .skip_while(|word| *word != COMPONENTS)
                .skip(1);
            if let (Some(read), Some(written)) = (files.next(), files.next()) {
                let master = fs::read(read).map_err(|err| err.to_string())?;
                let ours = stored_components(&master).map_err(|err| err.to_string())?;
                let mut theirs = fs::read(written).map_err(|err| err.to_string())?;
                change(&ours, &mut theirs);
                fs::write(written, theirs).map_err(|err| err.to_string())?;
            }
            Ok(ran)
        };
        check(&run, root.path()).expect("every reference is asked")
    }

    #[test]
    fn a_jpeg_whose_reference_is_changed_in_one_sample_by_2_is_a_finding() {
        let refusal = "vips refuses it: not a picture";
        // In the order in which they are asked about.
        let names = ["gray_plain", "inks", "rgb_plain", "rgb_progressive", "wide"]
            .map(|name| format!("tests/fixtures/{name}.jpg"));
        let tally = |verdicts: &str, number: u8| {
            format!(
                "{verdicts}, 0 refused by their one reference, 0 without an opinion, 0 not decoded \
                 here; 5 JPEG by {number}"
            )
        };
        let agreed = tally("5 agreed, 0 findings, 0 without a verdict", 2);
        let undecided = names
            .iter()
            .map(|name| format!("{name}: no verdict: {refusal}"))
            .chain([tally("0 agreed, 0 findings, 5 without a verdict", 1)]);
        for (is_beside, number, unchanged) in
            [(true, 2, vec![agreed]), (false, 1, undecided.collect())]
        {
            assert_eq!(
                after_a_change(is_beside, |_, _| {}),
                Findings::new(unchanged, Vec::new())
            );
            // The first component is at full size in each, and its first sample
            // is the first there is.
            let samples = RefCell::new(Vec::new());
            let changed = after_a_change(is_beside, |ours, theirs| {
                if let (Some(own), Some(sample)) = (ours.first(), theirs.first_mut()) {
                    *sample = own.checked_add(2).unwrap_or_else(|| own.saturating_sub(2));
                    samples.borrow_mut().push((*own, *sample));
                }
            });
            let faults = names
                .iter()
                .zip(samples.into_inner())
                .map(|(name, (own, sample))| {
                    let apart = format!("component 1 at 0,0 is {own} here, {sample} libjpeg");
                    if is_beside {
                        format!("{name}: {apart}")
                    } else {
                        format!("{name}: served here, and {apart}; {refusal}")
                    }
                });
            let measured = vec![tally("0 agreed, 5 findings, 0 without a verdict", number)];
            assert_eq!(changed, Findings::new(measured, faults.collect()));
        }
    }

    #[test]
    fn a_change_to_a_subsampled_component_alone_is_no_finding() {
        let progressive =
            fs::read(repository("tests/fixtures/rgb_progressive.jpg")).expect("committed");
        let run = |command: &mut Command| {
            let ran = output(command)?;
            let written = command.get_args().last().ok_or("no file")?;
            let mut theirs = fs::read(written).map_err(|err| err.to_string())?;
            for [_, chroma @ ..] in theirs.as_chunks_mut::<3>().0 {
                *chroma = chroma.map(|sample| sample.wrapping_add(128));
            }
            fs::write(written, theirs).map_err(|err| err.to_string())?;
            Ok(ran)
        };
        assert_eq!(components_apart(&run, &progressive), Ok(None));
    }

    #[test]
    fn libvips_reads_the_colour_of_a_png_from_its_profile_alone() {
        for (names, expected) in [
            (&[][..], false),
            (&[b"gAMA"], true),
            (&[b"cHRM"], false),
            (&[b"gAMA", b"cHRM"], true),
            (&[b"gAMA", b"sRGB"], false),
            (&[b"cHRM", b"gAMA", b"iCCP"], false),
            (&[b"iCCP", b"cICP"], true),
        ] {
            let mut png = b"\x89PNG\r\n\x1A\n".to_vec();
            for name in names {
                png.extend([&b"\0\0\0\x02"[..], *name, b"..", b"crc."].concat());
            }
            assert_eq!(is_a_png_of_unread_colour(&png), expected, "{names:?}");
        }
    }

    #[test]
    fn the_compression_of_a_tiff_is_read_in_either_order_and_width() {
        let first_tag = |file, wanted| tag(file, Tiff(file).first()?, wanted);
        let classic = b"MM\0\x2A\0\0\0\x08\0\x02\
            \x01\0\0\x03\0\0\0\x01\0\x07\0\0\
            \x01\x03\0\x03\0\0\0\x01\0\x07\0\0";
        assert_eq!(first_tag(classic, 259), Some(7));
        // Without the entry, a tag's value is not taken for another's.
        assert_eq!(
            first_tag(classic.get(..22).expect("it is longer"), 259),
            None
        );
        let big = b"II\x2B\0\x08\0\0\0\x10\0\0\0\0\0\0\0\
            \x01\0\0\0\0\0\0\0\
            \x03\x01\x03\0\x01\0\0\0\0\0\0\0\x05\x80\0\0\0\0\0\0";
        assert_eq!(first_tag(big, 259), Some(0x8005));
        // More entries than any file holds, and none of them the tag.
        let endless = b"II\x2B\0\x08\0\0\0\x10\0\0\0\0\0\0\0\
            \xFF\xFF\xFF\xFF\xFF\xFF\xFF\x7F";
        assert_eq!(first_tag(endless, 259), None);
    }

    /// The chunks before the pixels may be of an odd length, or a frame.
    #[test]
    fn a_webp_is_lossy_by_the_chunk_its_pixels_are_in() {
        let frame = [b"ANMF\x20\0\0\0".as_slice(), &[0; 16]].concat();
        for (before, is_lossy) in [
            (b"".as_slice(), true),
            (b"ICCP\x03\0\0\0abc\0", true),
            (&frame, true),
            (b"ICCP\xFF\0\0\0abc\0", false),
        ] {
            let of = |name: &[u8]| {
                let file = [b"RIFF\0\0\0\0WEBP", before, name, b"\x02\0\0\0ab"].concat();
                facts_of(MasterKind::Webp, &file, first_of(&file)).expect("it is held")
            };
            let (lossy, lossless) = (of(b"VP8 "), of(b"VP8L"));
            assert_eq!(
                (lossy.is_lossless, lossy.is_luma_and_chroma),
                (!is_lossy, is_lossy)
            );
            assert_eq!(
                (lossless.is_lossless, lossless.is_luma_and_chroma),
                (true, false)
            );
        }
    }

    #[test]
    fn libvips_has_an_opinion_of_a_pnm_whose_white_it_knows() {
        for (most, is_unread) in [("255", false), ("65535", false), ("100", true), ("", true)] {
            let file = format!("P5\n1 1\n{most}\n");
            let held = facts_of(MasterKind::Pnm, file.as_bytes(), first_of(file.as_bytes()))
                .expect("it is held");
            assert_eq!(held.references, Decoders::Libvips { is_unread }, "{most}");
        }
    }

    #[test]
    fn the_largest_sample_of_a_pnm_file_is_the_fourth_word_of_its_header() {
        for (file, largest) in [
            (&b"P5\n2 1\n255\n\x05\x09"[..], Some(255)),
            (b"P6\n# made by 2 1 7\n2 1\n65535\n\0\0", Some(u16::MAX)),
            (b"P5\n2 1\n0\n", None),
            (b"P5\n2 1", None),
        ] {
            assert_eq!(largest_sample(file), largest);
        }
    }

    /// The file `jp2` with `icc` in the place of what it says of its colour.
    fn with_profile(jp2: &[u8], icc: &[u8]) -> Vec<u8> {
        let boxed = |name: &[u8], content: &[u8]| {
            let length = u32::try_from(content.len()).expect("a small box");
            [&length.saturating_add(8).to_be_bytes(), name, content].concat()
        };
        let place = |name: &[u8]| {
            jp2.windows(8)
                .position(|window| window.ends_with(name))
                .expect("the box is there")
        };
        let (start, header) = jp2.split_at(place(b"jp2h"));
        // The first box in the header is the image's, of 22 bytes.
        let image = header.get(8..30).expect("the header is whole");
        let (_, codestream) = jp2.split_at(place(b"jp2c"));
        let colour = boxed(b"colr", &[b"\x02\0\0", icc].concat());
        let stated = boxed(b"jp2h", &[image, &colour].concat());
        [start, &stated, codestream].concat()
    }

    #[test]
    fn a_jp2_with_a_profile_is_judged_in_srgb() {
        for (depth, most) in [("8", 2), ("16", 3)] {
            judged_in_srgb(depth, most);
        }
    }

    /// Hold a JP2 of so many bits that has a profile to the same picture as a
    /// PNG that has it.
    fn judged_in_srgb(depth: &str, allowed: u8) {
        let scratch = TempDir::new().expect("a scratch directory");
        let at = |name: &str| scratch.path().join(name);
        let vips = |operation: &str, from: &Path, to: &str, options: &[&str]| {
            run_well(
                Command::new("vips")
                    .arg(operation)
                    .arg(from)
                    .arg(at(to))
                    .args(options),
            )
            .expect("libvips makes the file");
        };
        // The picture as a PNG in Display P3, and its stored samples as a JP2.
        let known = repository("tests/fixtures/jp2_palette_twin.png");
        vips(
            "icc_transform",
            &known,
            "wide.png",
            &["p3", "--input-profile", "srgb", "--depth", depth],
        );
        vips("copy", &at("wide.png"), "wide.ppm", &[]);
        vips("copy", &at("wide.png"), "wide.jpg", &[]);
        run_well(
            Command::new("opj_compress")
                .arg("-i")
                .arg(at("wide.ppm"))
                .arg("-o")
                .arg(at("plain.jp2")),
        )
        .expect("OpenJPEG makes the file");
        let read = |name: &str| fs::read(at(name)).expect("it is made");
        // An APP2 segment holds the profile after 14 bytes that name it.
        let jpeg = read("wide.jpg");
        let icc = segments(&jpeg)
            .filter(|(marker, _)| *marker == 0xE2)
            .find_map(|(_, body)| body.strip_prefix(b"ICC_PROFILE\0\x01\x01"))
            .expect("the JPEG has the profile");
        fs::write(at("wide.jp2"), with_profile(&read("plain.jp2"), icc)).expect("it is written");

        let one = |path: &Path, kind| {
            let master = fs::read(path).expect("it is made");
            let page = first_of(&master);
            let held = facts_of(kind, &master, page).expect("it is held");
            let asked = ask(&output, path, &master, page, held).expect("the references are asked");
            let first = match asked.opinions {
                Opinions::One(first) | Opinions::Two(first, _) => Some(first),
                Opinions::None(_) => None,
            }
            .expect("a reference has an opinion");
            (asked.most, first.answer.expect("it reads the file"))
        };
        // libvips converts the PNG by the profile it holds.
        let (most_of_png, right) = one(&at("wide.png"), MasterKind::Png);
        let (most, picture) = one(&at("wide.jp2"), MasterKind::Jp2);
        assert_eq!((most_of_png, most), (allowed, allowed));
        assert_eq!(
            difference(("PNG", &right), ("JP2", &picture), allowed),
            None,
            "{depth}"
        );
        // Without the conversion the two are far apart.
        let (exact, stored) = one(&at("plain.jp2"), MasterKind::Jp2);
        assert_eq!(exact, 0);
        assert!(difference(("PNG", &right), ("stored", &stored), allowed).is_some());
    }

    #[test]
    fn a_profile_is_read_from_a_colour_box_of_method_2_alone() {
        assert_eq!(profile(b"\0\0\0\x0Ecolr\x02\0\0abcd"), Some(&b"abc"[..]));
        assert_eq!(profile(b"\0\0\0\x0Fcolr\x01\0\0\0\0\0\x10"), None);
        assert_eq!(profile(b"\0\0\0\x20colr\x02\0\0abc"), None);
        assert_eq!(profile(b"no box"), None);
    }

    #[test]
    fn a_command_that_fails_ends_in_its_last_words_or_its_status() {
        let said = |words: &str| {
            let answer = failed(words);
            tried(&|_| Ok(answer.clone()), &mut Command::new("vips"))
        };
        assert_eq!(
            said("first\n  the reason \n\n"),
            Err(Stop::Failed("the reason".to_owned()))
        );
        assert_eq!(
            said("\n"),
            Err(Stop::Failed(platform::exit_status(1).to_string()))
        );
    }

    /// Run a command where it is found, and write to stderr when it is not.
    ///
    /// # Errors
    ///
    /// As [`output`].
    fn run_well(command: &mut Command) -> Result<(), String> {
        bytes(&output, command).map(drop)
    }

    /// A repository whose corpus is what `plant` puts in it.
    ///
    /// # Errors
    ///
    /// A file cannot be written, or `git` fails.
    fn planted(plant: impl FnOnce(&Path) -> Result<(), String>) -> Result<TempDir, String> {
        let root = TempDir::new().map_err(|err| err.to_string())?;
        let fixtures = root.path().join("tests/fixtures");
        fs::create_dir_all(&fixtures).map_err(|err| err.to_string())?;
        run_well(git::command(root.path()).args(["init", "--quiet"]))?;
        plant(&fixtures)?;
        run_well(git::command(root.path()).args(["add", "."]))?;
        Ok(root)
    }

    /// Copy the fixtures `names` to the directory `to`.
    ///
    /// # Errors
    ///
    /// One cannot be copied.
    fn copied(names: &[&str], to: &Path) -> Result<(), String> {
        names.iter().try_for_each(|name| {
            fs::copy(repository("tests/fixtures").join(name), to.join(name))
                .map(drop)
                .map_err(|err| format!("{name}: {err}"))
        })
    }

    #[test]
    fn a_link_into_a_suite_is_not_voted_on() {
        let planted = planted(|fixtures| {
            copied(&["rgb_plain.png"], fixtures)?;
            let root = fixtures
                .ancestors()
                .nth(2)
                .ok_or("the fixtures are two directories down")?;
            let corpus = root.join("fuzz/corpus/master_png");
            let suite = root.join("vendor/suite");
            for directory in [&corpus, &suite] {
                fs::create_dir_all(directory).map_err(|err| err.to_string())?;
            }
            copied(&["cut_rgb.png"], &corpus)?;
            copied(&["layout_palette.png"], &suite)?;
            for (to, name) in [
                (["vendor", "suite", "layout_palette.png"], "of_a_suite.png"),
                (["tests", "fixtures", "rgb_plain.png"], "of_a_fixture.png"),
            ] {
                // Windows takes no `/` in what a link holds.
                let target: PathBuf = [".."; 3].into_iter().chain(to).collect();
                link(target, &corpus.join(name)).map_err(|err| err.to_string())?;
            }
            Ok(())
        })
        .expect("a repository");
        let root = planted.path().canonicalize().expect("it is there");
        assert_eq!(
            tracked(&output, &root),
            Ok(BTreeSet::from([
                root.join("fuzz/corpus/master_png/cut_rgb.png"),
                root.join("tests/fixtures/rgb_plain.png"),
            ]))
        );
    }

    #[test]
    fn masters_that_every_reference_refuses_fail_the_vote_and_are_named() {
        let root = planted(|fixtures| {
            copied(
                &["PROVENANCE.md", "jp2_gray.jp2", "layout_gray_twin.png"],
                fixtures,
            )
        })
        .expect("a repository");
        // In the place of each reference, a program that refuses every file.
        let run = |command: &mut Command| {
            if command.get_program() == "git" {
                output(command)
            } else {
                Ok(failed("not a picture"))
            }
        };
        assert_eq!(
            check(&run, root.path()),
            Ok(Findings::new(
                vec![
                    "tests/fixtures/layout_gray_twin.png: one opinion: vips refuses it: not a \
                     picture"
                        .to_owned(),
                    "0 agreed, 1 findings, 0 without a verdict, 1 refused by their one reference, \
                     0 without an opinion, 0 not decoded here; 1 JP2 by 2; 1 PNG by 1"
                        .to_owned(),
                ],
                vec![
                    "tests/fixtures/jp2_gray.jp2: served here, and opj_decompress refuses it: not \
                     a picture; jasper refuses it: not a picture"
                        .to_owned()
                ]
            ))
        );
    }

    /// The colour that a JPEG states by EXIF: the three directories that lead
    /// to an interoperability index of `R03`, which is Adobe RGB.
    const R03: &[u8] = b"\xFF\xE1\0\x46Exif\0\0II*\0\x08\0\0\0\
        \x01\0\x69\x87\x04\0\x01\0\0\0\x1A\0\0\0\0\0\0\0\
        \x01\0\x05\xA0\x04\0\x01\0\0\0\x2C\0\0\0\0\0\0\0\
        \x01\0\x01\0\x02\0\x04\0\0\0R03\0\0\0\0\0";

    #[test]
    fn a_jpeg_is_adobe_rgb_by_exif_where_it_has_no_profile() {
        let jpeg = |parts: &[&[u8]]| [b"\xFF\xD8", &*parts.concat()].concat();
        let profile = b"\xFF\xE2\0\x0EICC_PROFILE\0";
        let other = b"\xFF\xE2\0\x06MPF\0";
        // `R08` is no index: only the whole of `R03` says Adobe RGB.
        let unknown: Vec<_> = R03
            .iter()
            .map(|byte| if *byte == b'3' { b'8' } else { *byte })
            .collect();
        for (parts, expected) in [
            (&[R03][..], true),
            (&[other, R03], true),
            (&[R03, profile], false),
            (&[&unknown], false),
            (&[b"\xFF\xE1\0\x05XMP", R03], true),
            (&[], false),
        ] {
            assert_eq!(is_adobe_rgb_by_exif(&jpeg(parts)), expected, "{parts:?}");
        }
    }

    #[test]
    fn a_kind_that_libvips_does_not_read_leaves_it_no_opinion() {
        let root = planted(|fixtures| {
            copied(&["gray_lossless_arithmetic.jpg"], fixtures)?;
            let read = |name: &str| {
                fs::read(repository("tests/fixtures").join(name)).map_err(|err| err.to_string())
            };
            let write = |name: &str, parts: &[&[u8]]| {
                fs::write(fixtures.join(name), parts.concat()).map_err(|err| err.to_string())
            };
            // After the first chunk, a gamma of 1 with its checksum.
            let png = read("layout_gray_twin.png")?;
            let (start, rest) = png.split_at(33);
            let gamma = b"\0\0\0\x04gAMA\0\x01\x86\xA0\x31\xE8\x96\x5F";
            write("gamma.png", &[start, gamma, rest])?;
            // The fixture's own EXIF does not say what its colour is.
            let plain = fixtures.join("plain.jpg[keep=none]");
            run_well(
                Command::new("vips")
                    .arg("copy")
                    .arg(repository("tests/fixtures/layout_gray_twin.png"))
                    .arg(plain),
            )?;
            let jpeg = fs::read(fixtures.join("plain.jpg")).map_err(|err| err.to_string())?;
            let (first, after) = jpeg.split_at(2);
            write("adobe.jpg", &[first, R03, after])
        })
        .expect("a repository");
        let why = "no opinion: vips reads it and gives no picture: it does not read the colour \
                   that the file states";
        assert_eq!(
            check(&output, root.path()),
            Ok(Findings::new(
                vec![
                    "tests/fixtures/adobe.jpg: agreed by one: vips has no opinion: it does not \
                     read the colour that the file states"
                        .to_owned(),
                    format!("tests/fixtures/gamma.png: {why}"),
                    "tests/fixtures/gray_lossless_arithmetic.jpg: agreed by one: vips has no \
                     opinion: it reads no lossless JPEG in arithmetic coding"
                        .to_owned(),
                    "3 agreed, 0 findings, 0 without a verdict, 0 refused by their one reference, \
                     1 without an opinion, 0 not decoded here; 2 JPEG by 1; 1 JPEG by 2; 1 PNG by 0"
                        .to_owned(),
                ],
                Vec::new()
            ))
        );
    }

    #[test]
    fn a_master_too_large_to_decode_whole_has_no_opinion() {
        let root = planted(|fixtures| {
            let seed = fs::read(repository(
                "fuzz/corpus/master_jpeg2000/one_tile_65536x32768.j2c",
            ))
            .map_err(|err| err.to_string())?;
            // The sides of the picture, and those of its one tile.
            let write = |name: &str, width: u32, height: u32| {
                let sides = [width.to_be_bytes(), height.to_be_bytes()].concat();
                let mut master = seed.clone();
                for place in [8..16, 24..32] {
                    drop(master.splice(place, sides.iter().copied()));
                }
                fs::write(fixtures.join(name), master).map_err(|err| err.to_string())
            };
            write("at_the_bound.j2c", 0x4000, 0x4000)?;
            write("past_the_bound.j2c", 0x4001, 0x4000)
        })
        .expect("a repository");
        let asked = RefCell::new(Vec::new());
        let run = |command: &mut Command| {
            if command.get_program() == "git" {
                return output(command);
            }
            asked.borrow_mut().push(line(command));
            Ok(failed("not a picture"))
        };
        assert_eq!(
            check(&run, root.path()),
            Ok(Findings::new(
                vec![
                    "tests/fixtures/past_the_bound.j2c: no opinion: its picture is 16385\u{d7}16384, \
                     more than is decoded whole"
                        .to_owned(),
                    "0 agreed, 1 findings, 0 without a verdict, 0 refused by their one reference, \
                     1 without an opinion, 0 not decoded here; 1 JPEG 2000 codestream by 0; 1 \
                     JPEG 2000 codestream by 2"
                        .to_owned(),
                ],
                vec![
                    "tests/fixtures/at_the_bound.j2c: served here, and opj_decompress refuses it: \
                     not a picture; jasper refuses it: not a picture"
                        .to_owned()
                ]
            ))
        );
        let commands = asked.into_inner();
        assert_eq!(commands.len(), 2, "{commands:?}");
        assert!(
            commands
                .iter()
                .all(|command| command.contains("at_the_bound.j2c")),
            "{commands:?}"
        );
    }

    /// Put in `fixtures` a TIFF that states its compression as a number of 32
    /// bits, of which the vote reads the first 16: they are 0, which is no
    /// compression's number.
    ///
    /// # Errors
    ///
    /// It cannot be made.
    fn compression_in_32_bits(fixtures: &Path) -> Result<(), String> {
        let mut master = fs::read(repository("tests/fixtures/layout_gray16.tif"))
            .map_err(|err| err.to_string())?;
        let entries = b"\x01\x03\0\x03\0\0\0\x01";
        let at = master
            .windows(entries.len())
            .position(|window| window == entries)
            .ok_or("no compression")?;
        let (_, entry) = master.split_at_mut(at);
        let [_, _, _, width, _, _, _, _, stated @ ..] = entry else {
            return Err("no entry".to_owned());
        };
        *width = 4;
        stated
            .first_chunk_mut::<4>()
            .ok_or("no value")?
            .rotate_right(2);
        fs::write(fixtures.join("long.tif"), master).map_err(|err| err.to_string())
    }

    #[test]
    fn a_master_that_nothing_is_held_of_fails_the_vote_by_name() {
        let root = planted(compression_in_32_bits).expect("a repository");
        assert_eq!(
            check(&output, root.path()),
            Ok(Findings::new(
                vec![Tally::default().to_string()],
                vec![
                    "tests/fixtures/long.tif: the vote holds nothing of a TIFF of compression 0"
                        .to_owned()
                ]
            ))
        );
    }

    #[test]
    fn every_kind_is_held_to_its_references() {
        let root = planted(|fixtures| {
            copied(
                &[
                    "PROVENANCE.md",
                    "cut_rgb.png",
                    "htj2k_lossless.jhc",
                    "htj2k_lossless.jph",
                    "j2k_lossless.j2c",
                    "jp2_gray.jp2",
                    "jp2_rgb16.jp2",
                    "jp2_subsampled.jp2",
                    "layout_gray_alpha.png",
                    "layout_planar.tif",
                    "layout_rgb16.tif",
                    "lossless_rgb.jpg",
                    "jp2_openjpeg_rgb16.ppm",
                    "rgb_plain.bmp",
                    "rgb_plain.gif",
                    "rgb_plain.webp",
                    "two_pages.tif",
                ],
                fixtures,
            )?;
            link("jp2_gray.jp2", &fixtures.join("twice.jp2")).map_err(|err| err.to_string())
        })
        .expect("a repository");
        copied(&["rgb_plain.png"], &root.path().join("tests/fixtures")).expect("it is untracked");
        // libvips words its refusal of planar tiles one way or another, by
        // which of its threads is the first to end.
        let run = |command: &mut Command| {
            if line(command).contains("layout_planar.tif") {
                return Ok(failed("planes apart"));
            }
            output(command)
        };
        let found = check(&run, root.path()).expect("every reference is asked");
        assert_eq!(
            found,
            Findings::new(
                vec![
                    "tests/fixtures/layout_planar.tif: one opinion: vips refuses it: planes apart"
                        .to_owned(),
                    "15 agreed, 0 findings, 0 without a verdict, 1 refused by their one reference, \
                     0 without an opinion, 1 not decoded here; 4 TIFF by 1; 1 JP2 by 1; 2 JP2 by \
                     2; 1 JPH by 1; 1 JPEG 2000 codestream by 2; 1 HTJ2K codestream by 1; 1 JPEG \
                     by 2; 1 PNG by 1; 1 GIF by 1; 1 WebP by 1; 1 BMP by 1; 1 PNM by 1"
                        .to_owned(),
                ],
                Vec::new()
            )
        );
    }

    #[test]
    fn a_tiff_of_every_layout_is_judged() {
        let root = planted(|fixtures| {
            copied(
                &[
                    "jpeg_tiff_lossless_gray.tif",
                    "jpeg_tiff_lossless_rgb.tif",
                    "jpeg_tiff_progressive.tif",
                    "layout_bits_white.tif",
                    "layout_cmyk_alpha.tif",
                    "layout_fax.tif",
                    "layout_gray_alpha.tif",
                    "layout_jpeg_gray_alpha.tif",
                    "layout_jpeg_gray_multiplied.tif",
                    "layout_jpeg_rgb_alpha.tif",
                    "layout_jpeg_rgb_multiplied.tif",
                    "layout_rgb_alpha.tif",
                    "layout_rgb_multiplied.tif",
                    "layout_strips.tif",
                    "layout_webp.tif",
                ],
                fixtures,
            )
        })
        .expect("a repository");
        assert_eq!(
            check(&output, root.path()),
            Ok(Findings::new(
                vec![
                    "15 agreed, 0 findings, 0 without a verdict, 0 refused by their one reference, \
                     0 without an opinion, 0 not decoded here; 15 TIFF by 1"
                        .to_owned()
                ],
                Vec::new()
            ))
        );
    }

    #[test]
    fn inks_without_a_profile_are_judged_as_what_they_leave_of_white() {
        let root = planted(|fixtures| {
            run_well(
                Command::new("vips")
                    .args(["icc_export"])
                    .arg(repository("tests/fixtures/rgb_plain.png"))
                    .arg(fixtures.join("inks.jpg[keep=none]"))
                    .args(["--output-profile", "cmyk"]),
            )
        })
        .expect("a repository");
        assert_eq!(
            check(&output, root.path()),
            Ok(Findings::new(
                vec![
                    "1 agreed, 0 findings, 0 without a verdict, 0 refused by their one reference, \
                     0 without an opinion, 0 not decoded here; 1 JPEG by 2"
                        .to_owned()
                ],
                Vec::new()
            ))
        );
    }

    #[test]
    fn a_master_with_a_profile_is_judged_in_srgb() {
        let root = planted(|fixtures| {
            for (name, depth) in [("wide.png", "8"), ("wide_and_deep.png", "16")] {
                run_well(
                    Command::new("vips")
                        .args(["icc_transform"])
                        .arg(repository("tests/fixtures/rgb_plain.png"))
                        .arg(fixtures.join(name))
                        .args(["p3", "--input-profile", "srgb", "--depth", depth]),
                )?;
            }
            Ok(())
        })
        .expect("a repository");
        assert_eq!(
            check(&output, root.path()),
            Ok(Findings::new(
                vec![
                    "2 agreed, 0 findings, 0 without a verdict, 0 refused by their one reference, \
                     0 without an opinion, 0 not decoded here; 2 PNG by 1"
                        .to_owned()
                ],
                Vec::new()
            ))
        );
    }

    #[test]
    fn a_master_stored_turned_is_judged_as_viewed() {
        let root = planted(|fixtures| {
            for (seed, name) in [
                (
                    "master_tiff/request_full_max_0_default_png_turned_6.tif",
                    "turned.tif",
                ),
                (
                    "master_jpeg/request_pixels_max_0_default_png_turned_5.jpg",
                    "turned.jpg",
                ),
                (
                    "master_png/request_pct_w_0_default_png_turned_8.png",
                    "turned.png",
                ),
            ] {
                let from = repository("fuzz/corpus").join(seed);
                fs::copy(&from, fixtures.join(name))
                    .map_err(|err| format!("{}: {err}", from.display()))?;
            }
            Ok(())
        })
        .expect("a repository");
        assert_eq!(
            check(&output, root.path()),
            Ok(Findings::new(
                vec![
                    "3 agreed, 0 findings, 0 without a verdict, 0 refused by their one reference, \
                     0 without an opinion, 0 not decoded here; 1 TIFF by 1; 1 JPEG by 2; 1 PNG by \
                     1"
                    .to_owned()
                ],
                Vec::new()
            ))
        );
    }

    /// The fixture `name`: where it is, its bytes, and the whole picture that is
    /// served of it, after `change` is made to its samples.
    fn fixture(name: &str, change: impl FnOnce(&mut [u8])) -> (PathBuf, Vec<u8>, Raster) {
        let path = repository("tests/fixtures").join(name);
        let bytes = fs::read(&path).expect("committed");
        let file = File::open(&path).expect("committed");
        let mut master = first_of(&bytes)
            .open(file, &Engine::default())
            .expect("it opens");
        let whole = decoded_or_refused(master.as_mut())
            .expect("it is asked for")
            .expect("it decodes");
        let mut samples = whole.data().to_vec();
        change(&mut samples);
        let here = Raster::new(whole.width(), whole.height(), whole.layout(), samples)
            .expect("as many samples");
        (path, bytes, here)
    }

    /// What [`served_apart`] says of the fixture `name`, after `change` is made to
    /// the samples that are served of it.
    fn apart(
        run: Run<'_>,
        name: &str,
        change: impl FnOnce(&mut [u8]),
    ) -> Result<Option<String>, Stop> {
        let (path, bytes, here) = fixture(name, change);
        served_apart(run, &path, &bytes, &here)
    }

    #[test]
    fn a_served_picture_is_held_to_the_references_by_the_allowance_of_its_kind() {
        // A lossless kind, two references, one of several pages, and a JPEG.
        for name in [
            "rgb_plain.png",
            "jp2_gray.jp2",
            "two_pages.tif",
            "rgb_plain.jpg",
        ] {
            assert_eq!(apart(&output, name, |_| {}), Ok(None), "{name}");
            let words = apart(&output, name, |samples| {
                if let Some(sample) = samples.first_mut() {
                    *sample = sample.wrapping_add(128);
                }
            })
            .map(|found| found.is_some_and(|words| words.starts_with("the pixel at 0,0 is ")));
            assert_eq!(words, Ok(true), "{name}");
        }
    }

    #[test]
    fn a_served_picture_that_is_not_judged_is_never_said_to_agree() {
        let failed_with = |words: &str| Err(Stop::Failed(words.to_owned()));
        let refuses = |program: &'static str| {
            move |command: &mut Command| {
                if command.get_program() == program {
                    Ok(failed("not a picture"))
                } else {
                    output(command)
                }
            }
        };
        for (name, program, words) in [
            ("rgb_plain.png", "vips", "vips refuses it: not a picture"),
            (
                "jp2_gray.jp2",
                "opj_decompress",
                "opj_decompress alone refuses it: not a picture",
            ),
            (
                "gray_lossless_arithmetic.jpg",
                "none",
                "vips has no opinion: it reads no lossless JPEG in arithmetic coding",
            ),
        ] {
            assert_eq!(
                apart(&refuses(program), name, |_| {}),
                failed_with(words),
                "{name}"
            );
        }
        assert_eq!(
            apart(
                &|_| Err("vips: not found".to_owned()),
                "rgb_plain.png",
                |_| {}
            ),
            Err(Stop::Broken("vips: not found".to_owned()))
        );
    }

    #[test]
    fn a_file_that_does_not_open_or_of_which_nothing_is_held_is_not_judged() {
        let here = gray([5, 9]);
        let asked = |_: &mut Command| Err("asked".to_owned());
        let path = repository("tests/fixtures/PROVENANCE.md");
        let bytes = fs::read(&path).expect("committed");
        let stop = served_apart(&asked, &path, &bytes, &here).expect_err("it is no master");
        assert!(
            matches!(&stop, Stop::Broken(words) if words != "asked"),
            "{stop:?}"
        );
        let root = planted(compression_in_32_bits).expect("a repository");
        let long = root.path().join("tests/fixtures/long.tif");
        let master = fs::read(&long).expect("it is planted");
        assert_eq!(
            served_apart(&asked, &long, &master, &here),
            Err(Stop::Failed(
                "the vote holds nothing of a TIFF of compression 0".to_owned()
            ))
        );
    }

    #[test]
    fn a_reference_that_cannot_be_started_is_an_error_and_not_a_refusal() {
        let root = planted(|fixtures| copied(&["jp2_gray.jp2"], fixtures)).expect("a repository");
        let asked = Cell::new(0_u32);
        let run = |command: &mut Command| {
            if line(command).starts_with("jasper") {
                asked.set(asked.get() + 1);
                return Err("jasper: not found".to_owned());
            }
            output(command)
        };
        assert_eq!(
            check(&run, root.path()),
            Err("tests/fixtures/jp2_gray.jp2: jasper: not found".to_owned())
        );
        assert_eq!(asked.get(), 1);
    }

    #[test]
    fn a_repository_without_a_master_does_not_pass() {
        let root = TempDir::new().expect("a scratch directory");
        assert_eq!(
            check(&|_| Ok(printed("")), root.path()),
            Err(format!("{}: no master to judge", root.path().display()))
        );
    }
}
