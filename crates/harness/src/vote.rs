// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Whether other decoders make of a master what this server makes of it.
//!
//! Every tracked master is decoded whole by `iiif-core`, and by decoders
//! that share no code with it: `OpenJPEG` and `JasPer` for classic JPEG 2000,
//! `OpenJPEG` for HTJ2K, and libvips for every other kind. `JasPer` reads no
//! HTJ2K, and the decoder of `OpenJPH` is by the author of `OpenJPEG`'s. A
//! picture the others do not make is a fault here, whatever the file.
//!
//! What a master is, and whether it is lossy, is read here from its own
//! header, and not asked of a decoder that is judged by the answer.

extern crate alloc;

use alloc::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};
use core::{fmt, iter, num::NonZero};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
};

use iiif_core::{
    codec::{Master, open_master},
    eval::evaluate,
    grammar::ImageRequest,
    image::{Layout, Raster},
    info::Limits,
};
use tempfile::TempDir;

use crate::{Run, audit::Findings, bytes};

/// Where the masters are: what the nightly search kept, and the fixtures.
const MASTERS: [&str; 2] = ["fuzz/corpus/master_open", "tests/fixtures"];

/// The furthest a sample may be from another decoder's where each converts the
/// colour by the master's profile.
const CONVERTED: u8 = 2;

/// The furthest it may be where the master is in inks.
const CONVERTED_INKS: u8 = 6;

/// What a master is, by its first bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    /// JPEG 2000 with the block coding of its first part.
    Jpeg2000,
    /// JPEG 2000 with the block coding of its part 15.
    Htj2k,
    /// TIFF or `BigTIFF`.
    Tiff,
    /// JPEG.
    Jpeg,
    /// PNG.
    Png,
    /// Any other that the server opens.
    Other,
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Jpeg2000 => "JPEG 2000",
            Self::Htj2k => "HTJ2K",
            Self::Tiff => "TIFF",
            Self::Jpeg => "JPEG",
            Self::Png => "PNG",
            Self::Other => "other",
        })
    }
}

/// What the header of a master says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sort {
    /// What it is.
    kind: Kind,
    /// Whether two sound decoders may round a sample of it apart.
    is_lossy: bool,
}

/// Why a reference has no picture of a master.
#[derive(Debug, PartialEq, Eq)]
enum Stop {
    /// It refuses the master, in these words.
    Refused(String),
    /// It could not be asked.
    Broken(String),
}

/// What one reference decoder makes of a master.
#[derive(Debug)]
struct Opinion {
    /// The program.
    by: &'static str,
    /// Its picture, or its words of refusal.
    answer: Result<Raster, String>,
}

/// What the reference decoders of a master's kind make of it.
#[derive(Debug)]
enum References {
    /// Its kind has one.
    One(Opinion),
    /// Its kind has two that share no code.
    Two(Opinion, Opinion),
}

/// What the references say of a master, and how near a sound picture is.
#[derive(Debug)]
struct Asked {
    /// Their answers.
    references: References,
    /// The furthest one sample may be from another decoder's.
    most: u8,
}

/// What the vote on a master comes to.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// Every decoder makes the same picture.
    Agreed,
    /// This server is alone in what it makes, as these words say.
    Finding(String),
    /// The two references differ, as these words say.
    Undecided(String),
    /// The one reference refuses it, in these words.
    Alone(String),
    /// This server refuses it.
    Unjudged,
}

/// How many masters the vote was on.
#[derive(Debug, Default, PartialEq, Eq)]
struct Tally {
    /// Those judged, by their kind and how many decoders have a say.
    judged: BTreeMap<(Kind, u32), u32>,
    /// Those whose references differ.
    undecided: u32,
    /// Those that open here and do not decode.
    refused: u32,
}

impl Tally {
    /// Count a master of this `kind`, by what the `vote` on it came to.
    fn count(&mut self, kind: Kind, references: &References, vote: &Verdict) {
        let masters = match vote {
            Verdict::Agreed | Verdict::Finding(_) => {
                let decoders = match references {
                    References::One(_) => 2,
                    References::Two(..) => 3,
                };
                self.judged.entry((kind, decoders)).or_default()
            }
            Verdict::Alone(_) => self.judged.entry((kind, 1)).or_default(),
            Verdict::Undecided(_) => &mut self.undecided,
            Verdict::Unjudged => &mut self.refused,
        };
        *masters = masters.saturating_add(1);
    }
}

impl fmt::Display for Tally {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "judged {} masters: ", self.judged.values().sum::<u32>())?;
        for ((kind, decoders), masters) in &self.judged {
            write!(f, "{masters} {kind} by {decoders}, ")?;
        }
        write!(
            f,
            "{} without a verdict, {} that do not decode here",
            self.undecided, self.refused
        )
    }
}

/// Vote on every tracked master of the repository at `root`.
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
    let mut tally = Tally::default();
    let (mut said, mut faults) = (Vec::new(), Vec::new());
    for path in tracked(run, &home)? {
        let name = path.strip_prefix(&home).unwrap_or(&path).display();
        let failed = |what: String| format!("{name}: {what}");
        let file = File::open(&path).map_err(|err| failed(err.to_string()))?;
        let Ok(mut master) = open_master(file) else {
            continue;
        };
        master.set_internal_parallelism(true);
        let ours = decoded(master.as_mut()).map_err(failed)?;
        let bytes = fs::read(&path).map_err(|err| failed(err.to_string()))?;
        let kind = Sort::of(&bytes).kind;
        let Asked { references, most } = ask(run, &path, &bytes).map_err(failed)?;
        let vote = verdict(ours.as_ref(), &references, most);
        tally.count(kind, &references, &vote);
        match vote {
            Verdict::Agreed | Verdict::Unjudged => {}
            Verdict::Finding(what) => faults.push(failed(what)),
            Verdict::Undecided(what) => said.push(format!("{name}: no verdict: {what}")),
            Verdict::Alone(what) => said.push(format!("{name}: one opinion: {what}")),
        }
    }
    if tally == Tally::default() {
        return Err(format!("{}: no master to judge", root.display()));
    }
    said.push(tally.to_string());
    Ok(Findings::new(said, faults))
}

/// The whole picture of `master` at its full size, which no limit cuts, or
/// nothing where it does not decode.
///
/// # Errors
///
/// The request for it cannot be made.
fn decoded(master: &mut dyn Master) -> Result<Option<Raster>, String> {
    let (width, height) = master.dimensions();
    let request = ImageRequest::parse("full/max/0/default.png").map_err(|err| err.to_string())?;
    let limits = Limits::new(
        NonZero::<u32>::MAX,
        NonZero::<u32>::MAX,
        NonZero::<u64>::MAX,
    );
    let plan = evaluate(&request, width, height, master.layout(), limits)
        .map_err(|err| err.to_string())?;
    Ok(master.decode_crop(plan.crop, (plan.out_w, plan.out_h)).ok())
}

/// Every tracked file under [`MASTERS`] in the repository at `root`, once
/// each: the corpus links to the fixtures.
///
/// # Errors
///
/// `git` does not list them, or one is not there.
fn tracked(run: Run<'_>, root: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let listed = bytes(
        run,
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["ls-files", "-z", "--"])
            .args(MASTERS),
    )?;
    String::from_utf8_lossy(&listed)
        .split_terminator('\0')
        .map(|name| {
            root.join(name)
                .canonicalize()
                .map_err(|err| format!("{name}: {err}"))
        })
        .collect()
}

impl Sort {
    /// What the header of the file `master` says of it.
    fn of(master: &[u8]) -> Self {
        let codestream = b"\xFF\x4F\xFF\x51";
        if master.starts_with(codestream) || master.get(4..8) == Some(b"jP  ") {
            let start = master
                .windows(codestream.len())
                .position(|window| window == codestream);
            return Self::of_a_codestream(start.and_then(|at| master.get(at..)).unwrap_or(&[]));
        }
        let (kind, is_lossy) = if master.starts_with(b"\xFF\xD8") {
            // The frame headers of the lossless processes (ITU-T T.81, Table
            // B.1).
            let is_lossless =
                segments(master).any(|(marker, _)| matches!(marker, 0xC3 | 0xC7 | 0xCB | 0xCF));
            (Kind::Jpeg, !is_lossless)
        } else if master.starts_with(b"II") || master.starts_with(b"MM") {
            (Kind::Tiff, compression(master) == Some(7))
        } else if master.starts_with(b"\x89PNG") {
            (Kind::Png, false)
        } else {
            (Kind::Other, false)
        };
        Self { kind, is_lossy }
    }

    /// What the main header of `codestream` says of it (ITU-T T.800, Annex
    /// A): one with a capabilities segment is HTJ2K, and the last byte of the
    /// coding style's parameters is 1 for the reversible transformation.
    fn of_a_codestream(codestream: &[u8]) -> Self {
        let main = || segments(codestream).take_while(|(marker, _)| *marker != 0x90);
        let is_reversible = main().any(|(marker, body)| marker == 0x52 && body.get(9) == Some(&1));
        Self {
            kind: if main().any(|(marker, _)| marker == 0x50) {
                Kind::Htj2k
            } else {
                Kind::Jpeg2000
            },
            is_lossy: !is_reversible,
        }
    }
}

/// The marker segments that follow the two bytes `stream` starts with, each a
/// marker's second byte and what follows its length. JPEG and JPEG 2000 write
/// them the same.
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

/// How the first image of the TIFF `file` is compressed: the value of its tag
/// 259.
fn compression(file: &[u8]) -> Option<usize> {
    let number = |at: usize, width: usize| -> Option<usize> {
        let field = file.get(at..)?.get(..width)?;
        let push = |value: usize, byte: &u8| value.wrapping_shl(8) | usize::from(*byte);
        Some(if file.starts_with(b"II") {
            field.iter().rev().fold(0, push)
        } else {
            field.iter().fold(0, push)
        })
    };
    // Where the first directory's place is, the width of that and of the
    // directory's count, an entry's length and where its value is in it.
    let (place, wide, count, entry, value) = if number(2, 2)? == 43 {
        (8, 8, 8, 20, 12)
    } else {
        (4, 4, 2, 12, 8)
    };
    let directory = number(place, wide)?;
    let first = directory.checked_add(count)?;
    // The count may be any number: the entries end with the file.
    let (at, _) = (first..)
        .step_by(entry)
        .take(number(directory, count)?)
        .map_while(|at| Some((at, number(at, 2)?)))
        .find(|(_, tag)| *tag == 259)?;
    number(at.checked_add(value)?, 2)
}

/// The colour profile in the header of a JP2 file: what follows the method,
/// the precedence and the approximation in a colour specification box whose
/// method is 2 (ISO/IEC 15444-1, I.5.3.3).
fn profile(master: &[u8]) -> Option<&[u8]> {
    let name = master.windows(4).position(|window| window == b"colr")?;
    let start = name.checked_sub(4)?;
    let length = u32::from_be_bytes(*master.get(start..)?.first_chunk()?);
    let content = master.get(start..)?.get(..usize::try_from(length).ok()?)?;
    content.get(8..)?.strip_prefix(b"\x02")?.get(2..)
}

/// Ask the references of the `master` at `path` for its picture.
///
/// # Errors
///
/// One cannot be asked.
fn ask(run: Run<'_>, path: &Path, master: &[u8]) -> Result<Asked, String> {
    let scratch = TempDir::new().map_err(|err| format!("a scratch directory: {err}"))?;
    let Sort { kind, is_lossy } = Sort::of(master);
    let mut most = u8::from(is_lossy);
    if !matches!(kind, Kind::Jpeg2000 | Kind::Htj2k) {
        let mut source = path.as_os_str().to_owned();
        source.push("[fail_on=warning]");
        let mut vips = Vips::new(run, scratch.path(), source.into());
        let answer = vips.as_served(&mut most);
        return Ok(Asked {
            references: References::One(opinion("vips", answer)?),
            most,
        });
    }
    // Neither decoder converts colours, or says that there is a profile.
    let icc = scratch.path().join("profile.icc");
    let stated = profile(master)
        .map(|bytes| fs::write(&icc, bytes).map(|()| icc.as_path()))
        .transpose()
        .map_err(|err| format!("{}: {err}", icc.display()))?;
    if stated.is_some() {
        most = CONVERTED;
    }
    let by = |program: &'static str, [input, output]: [&str; 2]| {
        let decoded = scratch.path().join(program);
        let mut command = Command::new(program);
        command
            .args([input.as_ref(), path.as_os_str()])
            .args([output.as_ref(), decoded.with_extension("pnm").as_os_str()]);
        opinion(program, whole(run, &mut command, &decoded, stated))
    };
    let openjpeg = by("opj_decompress", ["-i", "-o"])?;
    let references = if kind == Kind::Htj2k {
        References::One(openjpeg)
    } else {
        References::Two(openjpeg, by("jasper", ["--input", "--output"])?)
    };
    Ok(Asked { references, most })
}

/// What the program `by` makes of a master, where `answer` is what became of
/// asking it.
///
/// # Errors
///
/// It could not be asked.
fn opinion(by: &'static str, answer: Result<Raster, Stop>) -> Result<Opinion, String> {
    match answer {
        Ok(picture) => Ok(Opinion {
            by,
            answer: Ok(picture),
        }),
        Err(Stop::Refused(words)) => Ok(Opinion {
            by,
            answer: Err(words),
        }),
        Err(Stop::Broken(words)) => Err(words),
    }
}

/// The picture that `decoder` writes as a PNM file, `place` with that
/// extension, in sRGB where the master states the profile `stated`, and each
/// sample rounded to the nearest of 8 bits: what is served of JPEG 2000.
///
/// # Errors
///
/// The decoder refuses the master or cannot be run, or the file cannot be
/// read.
fn whole(
    run: Run<'_>,
    decoder: &mut Command,
    place: &Path,
    stated: Option<&Path>,
) -> Result<Raster, Stop> {
    tried(run, decoder)?;
    let written = place.with_extension("pnm");
    let broken = |what: &dyn fmt::Display| Stop::Broken(format!("{}: {what}", written.display()));
    let picture = fs::read(&written).map_err(|err| broken(&err))?;
    let largest = largest_sample(&picture).ok_or_else(|| broken(&"not a PNM file"))?;
    fs::create_dir_all(place).map_err(|err| broken(&err))?;
    let mut vips = Vips::new(run, place, written.clone());
    let whitest = f64::from(largest);
    let deepest = f64::from(u16::MAX);
    match stated.map(Path::to_string_lossy) {
        None => vips.rounded(255.0_f64 / whitest)?,
        Some(icc) if largest > 255 => {
            vips.then("linear", &[&(deepest / whitest).to_string(), "0.5"])?;
            vips.then("cast", &["ushort"])?;
            vips.convert(&["--input-profile", &icc], true)?;
            vips.rounded(255.0_f64 / deepest)?;
        }
        Some(icc) => {
            vips.rounded(255.0_f64 / whitest)?;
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
/// [`Stop::Refused`] with the last line it says when it fails, and
/// [`Stop::Broken`] when it cannot be started.
fn tried(run: Run<'_>, command: &mut Command) -> Result<String, Stop> {
    let ran = run(command).map_err(Stop::Broken)?;
    if ran.status.success() {
        return Ok(String::from_utf8_lossy(&ran.stdout).into_owned());
    }
    let words = String::from_utf8_lossy(&ran.stderr);
    let last = words.lines().rfind(|line| !line.trim().is_empty());
    Err(Stop::Refused(last.map_or_else(
        || ran.status.to_string(),
        |line| line.trim().to_owned(),
    )))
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
    /// where the file says what its colours are, at 8 bits, each the high byte
    /// of a deeper sample, and over white.
    ///
    /// The conversion of a colour raises `most`, the furthest a sample may be
    /// from another decoder's.
    ///
    /// # Errors
    ///
    /// libvips does not read the master whole, or cannot be run.
    fn as_served(&mut self, most: &mut u8) -> Result<Raster, Stop> {
        let header = self.header()?;
        let is_deep = header.get("format") == "ushort";
        let is_ink = header.get("interpretation") == "cmyk";
        let has_profile = header.fields.contains_key("icc-profile-data");
        if is_ink {
            *most = CONVERTED_INKS;
        } else if has_profile {
            *most = CONVERTED;
        }
        if has_profile {
            self.convert(&["--embedded"], is_deep)?;
        }
        if is_deep {
            self.then("cast", &["uchar", "--shift"])?;
        }
        if is_ink && !has_profile {
            return self.of_plain_inks();
        }
        if matches!(self.header()?.number("bands"), 2 | 4) {
            // Of whole numbers, `flatten` rounds down.
            self.then("cast", &["double"])?;
            self.then("flatten", &["--background", "255", "--max-alpha", "255"])?;
            self.rounded(1.0_f64)?;
        }
        self.raster()
    }

    /// The picture of 8-bit inks that no profile describes: of each of cyan,
    /// magenta and yellow what is left of white, times what black leaves.
    ///
    /// # Errors
    ///
    /// As [`Self::then`].
    fn of_plain_inks(&mut self) -> Result<Raster, Stop> {
        self.then("invert", &[])?;
        let inverted = self.file.clone();
        self.then("extract_band", &["3"])?;
        let black = self.file.to_string_lossy().into_owned();
        self.file = inverted;
        self.then("extract_band", &["0", "--n", "3"])?;
        self.step("multiply", &[&black], &[])?;
        self.rounded(255.0_f64.recip())?;
        self.raster()
    }

    /// Convert the picture to sRGB at its own depth, 16 bits where it `is_deep`
    /// and 8 where not, from the colours that `stated` tells `vips` of.
    ///
    /// # Errors
    ///
    /// As [`Self::then`].
    fn convert(&mut self, stated: &[&str], is_deep: bool) -> Result<(), Stop> {
        let depth = if is_deep { "16" } else { "8" };
        let options = [&["srgb", "--depth", depth], stated].concat();
        self.then("icc_transform", &options)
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

    /// The samples of the picture, one of 8-bit gray or RGB.
    ///
    /// # Errors
    ///
    /// As [`Self::then`], or [`Stop::Broken`] where the picture is of another
    /// kind: the steps above do not make of it what is served.
    fn raster(&self) -> Result<Raster, Stop> {
        let header = self.header()?;
        let samples = self.scratch.join("samples");
        tried(
            self.run,
            Command::new("vips")
                .arg("rawsave")
                .arg(&self.file)
                .arg(&samples),
        )?;
        let layout = if header.number("bands") == 1 {
            Layout::Gray8
        } else {
            Layout::Rgb8
        };
        let data = fs::read(&samples).map_err(|err| Stop::Broken(err.to_string()))?;
        Raster::new(
            header.number("width"),
            header.number("height"),
            layout,
            data,
        )
        .map_err(|err| Stop::Broken(format!("vips gives neither 8-bit gray nor RGB: {err}")))
    }
}

/// What the vote on a master comes to, where this server makes `ours` of it,
/// or nothing, and a sample may be `most` from another decoder's.
fn verdict(ours: Option<&Raster>, references: &References, most: u8) -> Verdict {
    let Some(here) = ours else {
        return Verdict::Unjudged;
    };
    match references {
        References::One(Opinion { by, answer }) => match answer {
            Err(words) => Verdict::Alone(format!("{by} refuses it: {words}")),
            Ok(theirs) => difference(("here", here), (by, theirs), most)
                .map_or(Verdict::Agreed, Verdict::Finding),
        },
        References::Two(one, other) => match (&one.answer, &other.answer) {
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
    use core::cell::Cell;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::{failed, line, output, printed, repository};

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
        let references = References::Two(by("one", one), by("two", two));
        verdict(Some(&gray(ours)), &references, 1)
    }

    /// The vote where this server makes `ours`, and one reference `answer`.
    fn of_one(ours: [u8; 2], answer: Result<[u8; 2], &str>) -> Verdict {
        verdict(Some(&gray(ours)), &References::One(by("one", answer)), 1)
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
    fn a_master_this_server_refuses_is_not_judged() {
        for references in [
            References::One(by("one", Ok([5, 9]))),
            References::Two(by("one", Err("bad")), by("two", Err("bad"))),
        ] {
            assert_eq!(verdict(None, &references, 1), Verdict::Unjudged);
        }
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

    /// What the header of the fixture `name` says of it.
    fn sort(name: &str) -> Sort {
        Sort::of(&fs::read(repository("tests/fixtures").join(name)).expect("it is committed"))
    }

    #[test]
    fn the_header_of_a_master_says_what_it_is_and_whether_it_is_lossy() {
        for (name, kind, is_lossy) in [
            ("jp2_gray.jp2", Kind::Jpeg2000, false),
            ("jp2_lossy.jp2", Kind::Jpeg2000, true),
            ("layout_lzw.tif", Kind::Tiff, false),
            ("layout_bigtiff_be.tif", Kind::Tiff, false),
            ("layout_bigtiff_le.tif", Kind::Tiff, false),
            ("jpeg_tiff_ycbcr420.tif", Kind::Tiff, true),
            ("rgb_plain.jpg", Kind::Jpeg, true),
            ("rgb_progressive.jpg", Kind::Jpeg, true),
            ("lossless_rgb.jpg", Kind::Jpeg, false),
            ("rgb_plain.png", Kind::Png, false),
        ] {
            assert_eq!(sort(name), Sort { kind, is_lossy }, "{name}");
        }
        assert_eq!(
            Sort::of(b"GIF89a"),
            Sort {
                kind: Kind::Other,
                is_lossy: false
            }
        );
    }

    #[test]
    fn the_compression_of_a_tiff_is_read_in_either_order_and_width() {
        let classic = b"MM\0\x2A\0\0\0\x08\0\x02\
            \x01\0\0\x03\0\0\0\x01\0\x07\0\0\
            \x01\x03\0\x03\0\0\0\x01\0\x07\0\0";
        assert_eq!(compression(classic), Some(7));
        // Without the entry, a tag's value is not taken for another's.
        assert_eq!(compression(classic.get(..22).expect("it is longer")), None);
        let big = b"II\x2B\0\x08\0\0\0\x10\0\0\0\0\0\0\0\
            \x01\0\0\0\0\0\0\0\
            \x03\x01\x03\0\x01\0\0\0\0\0\0\0\x05\x80\0\0\0\0\0\0";
        assert_eq!(compression(big), Some(0x8005));
        // More entries than any file holds, and none of them the tag.
        let endless = b"II\x2B\0\x08\0\0\0\x10\0\0\0\0\0\0\0\
            \xFF\xFF\xFF\xFF\xFF\xFF\xFF\x7F";
        assert_eq!(compression(endless), None);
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
        for depth in ["8", "16"] {
            judged_in_srgb(depth);
        }
    }

    /// Hold a JP2 of so many bits that has a profile to the same picture as a
    /// PNG that has it.
    fn judged_in_srgb(depth: &str) {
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

        let one = |path: &Path| {
            let master = fs::read(path).expect("it is made");
            let asked = ask(&output, path, &master).expect("the references are asked");
            let (References::One(first) | References::Two(first, _)) = asked.references;
            (asked.most, first.answer.expect("it reads the file"))
        };
        // libvips converts the PNG by the profile it holds.
        let (most_of_png, right) = one(&at("wide.png"));
        let (most, picture) = one(&at("wide.jp2"));
        assert_eq!((most_of_png, most), (2, 2));
        assert_eq!(
            difference(("PNG", &right), ("JP2", &picture), 2),
            None,
            "{depth}"
        );
        // Without the conversion the two are far apart.
        let (exact, stored) = one(&at("plain.jp2"));
        assert_eq!(exact, 0);
        assert!(difference(("PNG", &right), ("stored", &stored), 2).is_some());
    }

    #[test]
    fn a_profile_is_read_from_a_colour_box_of_method_2_alone() {
        assert_eq!(profile(b"\0\0\0\x0Ecolr\x02\0\0abcd"), Some(&b"abc"[..]));
        assert_eq!(profile(b"\0\0\0\x0Fcolr\x01\0\0\0\0\0\x10"), None);
        assert_eq!(profile(b"\0\0\0\x20colr\x02\0\0abc"), None);
        assert_eq!(profile(b"no box"), None);
    }

    #[test]
    fn a_command_that_fails_refuses_in_its_last_words_or_by_its_status() {
        let said = |words: &str| {
            let answer = failed(words);
            tried(&|_| Ok(answer.clone()), &mut Command::new("vips"))
        };
        assert_eq!(
            said("first\n  the reason \n\n"),
            Err(Stop::Refused("the reason".to_owned()))
        );
        assert_eq!(said("\n"), Err(Stop::Refused("exit status: 1".to_owned())));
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
        run_well(
            Command::new("git")
                .args(["init", "--quiet"])
                .arg(root.path()),
        )?;
        plant(&fixtures)?;
        run_well(
            Command::new("git")
                .arg("-C")
                .arg(root.path())
                .args(["add", "."]),
        )?;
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

    /// `jp2_palette.jp2` with the length of its coding-style segment one too
    /// long. `j2k` 0.15.1 does not read the length
    /// (<https://github.com/frames-sg/j2k/issues/500>), so it is served.
    fn wrong_length() -> Vec<u8> {
        let mut file = fs::read(repository("tests/fixtures/jp2_palette.jp2")).expect("committed");
        let at = file
            .windows(4)
            .position(|window| window == b"\xFF\x52\0\x0C")
            .expect("it has a coding style");
        *file
            .iter_mut()
            .skip(at)
            .nth(3)
            .expect("the segment is whole") = 13;
        file
    }

    #[test]
    fn a_master_served_here_and_refused_by_both_references_fails_the_vote_by_name() {
        let root = planted(|fixtures| {
            fs::write(fixtures.join("wrong.jp2"), wrong_length()).map_err(|err| err.to_string())
        })
        .expect("a repository");
        assert_eq!(
            check(&output, root.path()),
            Ok(Findings::new(
                vec![
                    "judged 1 masters: 1 JPEG 2000 by 3, 0 without a verdict, 0 that do not \
                     decode here"
                        .to_owned()
                ],
                vec![
                    "tests/fixtures/wrong.jp2: served here, and opj_decompress refuses it: ERROR \
                     -> opj_decompress: failed to read the header; jasper refuses it: error: \
                     cannot load image data"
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
                    "jp2_gray.jp2",
                    "jp2_rgb16.jp2",
                    "jp2_subsampled.jp2",
                    "layout_gray_alpha.png",
                    "layout_planar.tif",
                    "layout_rgb16.tif",
                    "lossless_rgb.jpg",
                ],
                fixtures,
            )?;
            let small = repository("tests/fixtures/jp2_openjpeg_palette.ppm");
            run_well(
                Command::new("ojph_compress")
                    .arg("-i")
                    .arg(&small)
                    .arg("-o")
                    .arg(fixtures.join("high.j2c"))
                    .args(["-reversible", "true"]),
            )?;
            symlink("jp2_gray.jp2", fixtures.join("twice.jp2")).map_err(|err| err.to_string())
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
                    "tests/fixtures/jp2_subsampled.jp2: no verdict: jasper alone refuses it: \
                     error: cannot encode image"
                        .to_owned(),
                    "tests/fixtures/layout_planar.tif: one opinion: vips refuses it: planes apart"
                        .to_owned(),
                    "judged 7 masters: 2 JPEG 2000 by 3, 1 HTJ2K by 2, 1 TIFF by 1, 1 TIFF by 2, \
                     1 JPEG by 2, 1 PNG by 2, 1 without a verdict, 1 that do not decode here"
                        .to_owned(),
                ],
                Vec::new()
            )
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
                    "judged 1 masters: 1 JPEG by 2, 0 without a verdict, 0 that do not decode here"
                        .to_owned()
                ],
                Vec::new()
            ))
        );
    }

    #[test]
    fn a_master_with_a_profile_is_judged_in_srgb() {
        let root = planted(|fixtures| {
            run_well(
                Command::new("vips")
                    .args(["icc_transform"])
                    .arg(repository("tests/fixtures/rgb_plain.png"))
                    .arg(fixtures.join("wide.png"))
                    .args(["p3", "--input-profile", "srgb"]),
            )
        })
        .expect("a repository");
        assert_eq!(
            check(&output, root.path()),
            Ok(Findings::new(
                vec![
                    "judged 1 masters: 1 PNG by 2, 0 without a verdict, 0 that do not decode here"
                        .to_owned()
                ],
                vec![
                    "tests/fixtures/wide.png: the pixel at 19,0 is [16, 1, 0] here, [19, 0, 0] \
                     vips"
                        .to_owned()
                ]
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
