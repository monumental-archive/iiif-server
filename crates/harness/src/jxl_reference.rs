// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Whether this server decodes the JPEG XL conformance suite as near to the
//! standard's own pictures as the standard asks (ISO/IEC 18181-3).
//!
//! Each case of the main profile has a reference picture and the profile that
//! its samples are in, which its `test.json` names by their SHA-256 and the
//! suite's publisher holds. The file says too how far a decoder may be from
//! that picture: at the furthest sample, and by the root of the mean square of
//! the differences of a channel. Both are computed here as the suite's
//! `scripts/conformance.py` computes them, on the samples of the decoder before
//! they are cut to 8 bits. An animation is judged by its first frame, which is
//! what is served of it.
//!
//! A stream that the audit fetches is served too. Where it holds a profile of a
//! matrix and curves, the picture served is held to the reference converted by
//! that profile in exact arithmetic.

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use core::num::NonZero;
use std::{fs, io::Cursor, path::Path};

use iiif_core::{
    codec::{
        DEFAULT_MAX_DECODE_PIXELS,
        jxl::{Stored, stored_samples},
        open_master,
    },
    colour::Engine,
};
use serde::Deserialize;
use tempfile::TempDir;

use crate::{
    Run,
    audit::Findings,
    fetched::{fetch, held},
    suite::{self, Call, Served},
    vote::{Stop, StoredSamples, decoded_or_refused, read_by_libvips},
};

/// The cases whose stream libvips does not read, for it has more channels than
/// libvips takes. The reference of each is in this repository.
const REFERENCED: [&str; 2] = ["cmyk_layers", "spot"];

/// How many levels of the depth that libvips gives a right decode may be from
/// libvips's, past what the standard allows: the one that libvips is from the
/// standard's own picture at most, and the half that rounding to it loses.
const LEVELS: f64 = 1.5;

/// How many levels of 255 a served sample may be from its reference converted to
/// sRGB: half of one is lost where the right one is rounded.
const SERVED: f64 = 1.0;

/// What red, green and blue of sRGB's light are of the X, Y and Z of a profile:
/// the inverse of the matrix of its primaries (IEC 61966-2-1), adapted from D65
/// to the D50 of ICC.1:2022 as its annex E has it.
const SRGB_OF_XYZ: [[f64; 3]; 3] = [
    [3.134_186_36, -1.617_208_96, -0.490_694_06],
    [-0.978_748_5, 1.916_130_1, 0.033_433_4],
    [0.071_963_93, -0.228_993_87, 1.405_753_73],
];

/// The name of the stream in the directory of its case.
const STREAM: &str = "input.jxl";

/// The name of the reference picture of a case.
const PICTURE: &str = "reference_image.npy";

/// The suite's lists of the cases of the main profile, one for each level.
const LISTS: [&str; 2] = ["main_level5.txt", "main_level10.txt"];

/// Where the suite's publisher holds each reference, by its SHA-256.
const STORE: &str = "https://storage.googleapis.com/jxl-conformance/objects";

/// The cases that this server is further from than the standard allows, each
/// for a library's fault, which a row of iiif-server#423 records.
pub const UPSTREAM: [(&str, &str); 1] = [(
    "alpha_premultiplied",
    "upstream, `jxl-color` 0.11.0, `linear_to_srgb`",
)];

/// The cases whose stream is not in this repository, each with its SHA-256.
///
/// It is for the terms of the picture that the stream is made of. The suite has
/// two cases of each of the two, and allows a decoder more in the second.
pub const ELSEWHERE: [(&str, &str); 4] = [
    ("bike", BIKE),
    ("bike_5", BIKE),
    ("cafe", CAFE),
    ("cafe_5", CAFE),
];

/// The SHA-256 of the stream of `bike`.
const BIKE: &str = "639efe13b89868688234ebb9ec36a0ed848ba01bde43681d3d37438d2e0c0370";

/// The SHA-256 of the stream of `cafe`.
const CAFE: &str = "cb4603bd089483fc1d63a039a3b758ec510f0090b74ce245b88b1e8feb54f0eb";

/// Where the suite's own repository has the cases, at the commit that
/// `vendor/jxl-conformance/PINNED.toml` names.
const REPOSITORY: &str = "https://raw.githubusercontent.com/libjxl/conformance/\
     b1d0f990b03e57bf6d137c365cd5dc8b470b9191/testcases";

/// What a `test.json` says of its case.
#[derive(Debug, Deserialize)]
struct Case {
    /// How far a decoder may be from the reference, for each frame.
    frames: Vec<Allowance>,
    /// The SHA-256 of each reference that the publisher holds, by its name.
    sha256sums: BTreeMap<String, String>,
}

impl Case {
    /// The case in `directory`.
    ///
    /// # Errors
    ///
    /// Its `test.json` cannot be read.
    fn of(directory: &Path) -> Result<Self, String> {
        serde_json::from_slice(&read(&directory.join("test.json"))?)
            .map_err(|err| format!("test.json: {err}"))
    }

    /// How far a decoder may be from the reference, for the first frame.
    ///
    /// # Errors
    ///
    /// It has no frame.
    fn allowed(&self) -> Result<Allowance, String> {
        let first = self.frames.first().copied();
        first.ok_or_else(|| "test.json: it has no frame".to_owned())
    }

    /// The SHA-256 of the reference `name`.
    ///
    /// # Errors
    ///
    /// The publisher holds none of that name.
    fn sha256(&self, name: &str) -> Result<&str, String> {
        let sum = self.sha256sums.get(name);
        sum.map(String::as_str)
            .ok_or_else(|| format!("test.json: it has no SHA-256 of {name}"))
    }
}

/// The furthest that a decoder may be from a reference.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
struct Allowance {
    /// By the root of the mean square of the differences of one channel.
    rms_error: f64,
    /// At one sample.
    peak_error: f64,
}

/// How far a picture is from its reference.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Distance {
    /// The root of the mean square of the differences of the channel where that
    /// is largest.
    rms: f64,
    /// The largest difference of one sample.
    peak: f64,
}

impl Distance {
    /// How far `ours` is from `reference`, pictures of this many `channels`. What
    /// is no number is the furthest of all.
    fn between(ours: &[f32], reference: &[f32], channels: usize) -> Self {
        let differences = || {
            ours.iter()
                .zip(reference)
                .map(|(sample, wanted)| (f64::from(*sample) - f64::from(*wanted)).abs())
        };
        let rms = |channel| {
            let (count, squares) = differences()
                .skip(channel)
                .step_by(channels)
                .fold((0.0_f64, 0.0_f64), |(count, squares), each| {
                    (count + 1.0_f64, each.mul_add(each, squares))
                });
            (squares / count).sqrt()
        };
        Self {
            rms: (0..channels).map(rms).max_by(f64::total_cmp).unwrap_or(0.0),
            peak: differences().max_by(f64::total_cmp).unwrap_or(0.0),
        }
    }

    /// How far `ours` is from its reference.
    ///
    /// # Errors
    ///
    /// The reference is of other sides or channels.
    fn of(ours: &Stored, (shape, wanted): &Picture) -> Result<Self, String> {
        if ours.shape != *shape {
            return Err(format!(
                "rows, columns and channels are {:?} here, {shape:?} in the reference",
                ours.shape
            ));
        }
        let [_, _, channels] = *shape;
        Ok(Self::between(&ours.samples, wanted, channels))
    }

    /// It, beside what the standard allows.
    fn beside(self, allowed: Allowance) -> String {
        format!(
            "rms {:.1e} of {:.1e}, peak {:.1e} of {:.1e}",
            self.rms, allowed.rms_error, self.peak, allowed.peak_error
        )
    }

    /// Whether the standard allows it.
    fn is_within(self, allowed: Allowance) -> bool {
        self.rms <= allowed.rms_error && self.peak <= allowed.peak_error
    }
}

/// The rows, columns and channels of a picture, and its samples.
type Picture = ([usize; 3], Vec<f32>);

/// The picture in the `file` of a reference.
///
/// # Errors
///
/// As [`first_picture`].
fn reference_in(file: &[u8]) -> Result<Picture, String> {
    first_picture(file).map_err(|why| format!("{PICTURE}: {why}"))
}

/// The first picture of a `NumPy` file of 32-bit floats.
///
/// # Errors
///
/// The file is not of that kind, or is cut short.
fn first_picture(file: &[u8]) -> Result<Picture, String> {
    let (header, samples) = file
        .strip_prefix(b"\x93NUMPY\x01\x00")
        .and_then(|rest| rest.split_first_chunk())
        .and_then(|(length, rest)| rest.split_at_checked(u16::from_le_bytes(*length).into()))
        .ok_or("it is no NumPy file of version 1")?;
    let said = String::from_utf8_lossy(header);
    if !said.contains("'descr': '<f4'") || !said.contains("'fortran_order': False") {
        return Err(format!("it does not hold 32-bit floats by rows: {said}"));
    }
    let shape: Vec<usize> = said
        .split_once("'shape': (")
        .and_then(|(_, rest)| rest.split_once(')'))
        .into_iter()
        .flat_map(|(sides, _)| sides.split(','))
        .filter_map(|side| side.trim().parse().ok())
        .collect();
    let [_, height, width, channels] = shape.as_slice() else {
        return Err(format!("it is not of frames of pictures: {said}"));
    };
    let count = height.saturating_mul(*width).saturating_mul(*channels);
    let picture = samples
        .as_chunks()
        .0
        .get(..count)
        .ok_or("it ends before its first picture does")?;
    Ok((
        [*height, *width, *channels],
        picture.iter().copied().map(f32::from_le_bytes).collect(),
    ))
}

/// The names of the cases of the main profile, of both its levels.
///
/// # Errors
///
/// A list cannot be read, or they name none.
fn cases(suite: &Path) -> Result<BTreeSet<String>, String> {
    let mut names = BTreeSet::new();
    for list in LISTS {
        let text =
            String::from_utf8(read(&suite.join(list))?).map_err(|err| format!("{list}: {err}"))?;
        names.extend(text.lines().map(str::to_owned));
    }
    if names.is_empty() {
        return Err(format!("{}: no case to judge", suite.display()));
    }
    Ok(names)
}

/// The bytes of the file at `path`.
///
/// # Errors
///
/// It cannot be read.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|err| format!("{}: {err}", path.display()))
}

/// Fetch each stream of `elsewhere`, a case with the SHA-256 of its stream, into
/// the directory `into`, laid out as the suite is.
///
/// # Errors
///
/// One cannot be fetched or written.
#[inline]
pub fn fetch_streams(run: Run<'_>, elsewhere: &[(&str, &str)], into: &Path) -> Result<(), String> {
    for (name, sha256) in elsewhere {
        // The suite's second case of a stream holds a link to the first's.
        let holder = name.strip_suffix("_5").unwrap_or(name);
        let stream = fetch(run, &format!("{REPOSITORY}/{holder}/{STREAM}"), sha256)?;
        let case = into.join(name);
        fs::create_dir_all(&case)
            .and_then(|()| fs::write(case.join(STREAM), stream))
            .map_err(|err| format!("{}: {err}", case.display()))?;
    }
    Ok(())
}

/// What the suite says of its file `name`: that every stream is sound.
#[inline]
#[must_use = "this only says what the suite does: nothing is decoded"]
pub fn call(name: &str) -> Option<Call> {
    (Path::new(name).file_name()? == STREAM).then_some(Call::Sound)
}

/// How the decode `ours`, its samples clipped to the range, differs from what
/// libvips reads of the same stream, or `None` where it does not.
///
/// A sample may be `peak` from the standard's own picture, and a level and a half
/// of the depth that libvips gives further from libvips's.
#[inline]
#[must_use = "this only compares: nothing is said of what it finds"]
pub fn apart_from_libvips(ours: &[f32], theirs: &StoredSamples, peak: f64) -> Option<String> {
    if ours.len() != theirs.samples.len() {
        return Some(format!(
            "{} samples here, {} vips",
            ours.len(),
            theirs.samples.len()
        ));
    }
    let most = LEVELS.mul_add(f64::from(theirs.level), peak);
    // A float is not cut to the range, here or there.
    let clipped = |sample: f32| {
        if theirs.level > 0.0_f32 {
            sample.clamp(0.0, 1.0)
        } else {
            sample
        }
    };
    ours.iter()
        .map(|sample| clipped(*sample))
        .zip(&theirs.samples)
        .enumerate()
        .find(|(_, (here, there))| {
            let apart = (f64::from(*here) - f64::from(**there)).abs();
            apart.is_nan() || apart > most
        })
        .map(|(at, (here, there))| {
            format!("sample {at} is {here} here, {there} vips, and may be {most:.1e} from it")
        })
}

/// How the decode of a stream differs from what judges it in the gate, or `None`
/// where it does not.
///
/// It is judged before its colours are converted: by what libvips reads, or where
/// it reads none by the standard's own picture, which is in `references`. Each
/// case's `test.json` is in the suite's directory `suite`. One of [`UPSTREAM`] is
/// expected to be apart, and it is a difference where it is not.
///
/// # Errors
///
/// [`Stop::Failed`] where libvips refuses the stream. [`Stop::Broken`] where it
/// cannot be asked, or the case or its reference cannot be read.
#[inline]
pub fn apart(
    run: Run<'_>,
    suite: &Path,
    references: &Path,
    served: Served<'_>,
) -> Result<Option<String>, Stop> {
    let name = served
        .path
        .parent()
        .and_then(Path::file_name)
        .unwrap_or_default();
    let case = Case::of(&suite.join(name)).map_err(Stop::Broken)?;
    let allowed = case.allowed().map_err(Stop::Broken)?;
    let ours = stored_samples(served.bytes, None).map_err(|err| Stop::Broken(err.to_string()))?;
    let found = if REFERENCED.iter().any(|held| name == *held) {
        let path = references.join(name).join(PICTURE);
        let distance = read(&path)
            .and_then(|file| held(file, &path.display().to_string(), case.sha256(PICTURE)?))
            .and_then(|file| Distance::of(&ours, &reference_in(&file)?))
            .map_err(Stop::Broken)?;
        (!distance.is_within(allowed)).then(|| distance.beside(allowed))
    } else {
        let theirs = read_by_libvips(run, served.path)?;
        apart_from_libvips(&ours.samples, &theirs, allowed.peak_error)
    };
    let expected = UPSTREAM.iter().find(|(listed, _)| name == *listed);
    Ok(match (found, expected) {
        (Some(_), Some(_)) => None,
        (None, Some((_, why))) => Some(format!(
            "it is no longer apart: delete its entry from the expected ones (it was there for \
             {why})"
        )),
        (unexpected, None) => unexpected,
    })
}

/// The curve that a profile has for one colour: the light of a sample.
#[derive(Debug, PartialEq)]
enum Curve {
    /// The samples it is given at, from 0 to 1, each with its light. It is
    /// straight between two (`curv`; ICC.1:2022, 10.6).
    Points(Vec<(f64, f64)>),
    /// A line, and from where it ends a power (`para`, function 3; ICC.1:2022,
    /// 10.18, whose letters follow in their order).
    Power {
        /// The power: g.
        power: f64,
        /// What a sample is multiplied by before it: a.
        scale: f64,
        /// What is added before it: b.
        offset: f64,
        /// The slope of the line: c.
        slope: f64,
        /// Where the line ends: d.
        end: f64,
    },
}

impl Curve {
    /// The one in a `tag`, or nothing where it is of another kind.
    fn read(tag: &[u8]) -> Option<Self> {
        if let Some(rest) = tag.strip_prefix(b"para\0\0\0\0\0\x03\0\0") {
            let (numbers, _) = rest.as_chunks();
            let [power, scale, offset, slope, end] = numbers.first_chunk()?.map(fixed);
            return Some(Self::Power {
                power,
                scale,
                offset,
                slope,
                end,
            });
        }
        let (count, values) = tag
            .strip_prefix(b"curv\0\0\0\0")?
            .split_first_chunk::<4>()?;
        // One of a single number is a power, and is no table.
        let last = u32::from_be_bytes(*count)
            .checked_sub(1)
            .and_then(NonZero::new)?
            .get();
        let (pairs, _) = values.as_chunks();
        let points: Vec<_> = (0..=last)
            .zip(pairs)
            .map(|(at, pair)| {
                (
                    f64::from(at) / f64::from(last),
                    f64::from(u16::from_be_bytes(*pair)) / f64::from(u16::MAX),
                )
            })
            .collect();
        (points.last()?.0 >= 1.0_f64).then_some(Self::Points(points))
    }

    /// The light of a `sample`, from 0 to 1.
    fn light(&self, sample: f64) -> f64 {
        match self {
            Self::Points(points) => {
                let (before, after) =
                    points.split_at(points.partition_point(|(at, _)| *at <= sample));
                match (before.last(), after.first()) {
                    (Some((from, low)), Some((to, high))) => {
                        ((sample - from) / (to - from)).mul_add(high - low, *low)
                    }
                    (Some((_, light)), None) | (None, Some((_, light))) => *light,
                    (None, None) => f64::NAN,
                }
            }
            Self::Power {
                power,
                scale,
                offset,
                slope,
                end,
            } => {
                if sample < *end {
                    slope * sample
                } else {
                    scale.mul_add(sample, *offset).powf(*power)
                }
            }
        }
    }
}

/// The number that a profile has as these bytes (`s15Fixed16Number`; ICC.1:2022,
/// 4.6).
fn fixed(bytes: [u8; 4]) -> f64 {
    f64::from(i32::from_be_bytes(bytes)) / 65_536.0_f64
}

/// A profile of a matrix and curves: for red, green and blue, its curve, and the
/// X, Y and Z of its light.
#[derive(Debug)]
struct Matrix([(Curve, [f64; 3]); 3]);

impl Matrix {
    /// The one in the bytes of a `profile`, or nothing where it is not one.
    ///
    /// # Errors
    ///
    /// It is one, and a part of it is of a kind that this does not read.
    fn read(profile: &[u8]) -> Result<Option<Self>, String> {
        let (entries, _) = profile.get(132..).unwrap_or_default().as_chunks::<12>();
        let tag = |name: [u8; 4]| {
            let &[_, _, _, _, place @ .., _, _, _, _] =
                entries.iter().find(|entry| entry.starts_with(&name))?;
            profile.get(usize::try_from(u32::from_be_bytes(place)).ok()?..)
        };
        let colour = |place: &[u8], curve: &[u8]| {
            let (numbers, _) = place.strip_prefix(b"XYZ \0\0\0\0")?.as_chunks();
            Some((Curve::read(curve)?, numbers.first_chunk()?.map(fixed)))
        };
        let parts = [
            (*b"rXYZ", *b"rTRC"),
            (*b"gXYZ", *b"gTRC"),
            (*b"bXYZ", *b"bTRC"),
        ]
        .map(|(place, curve)| tag(place).zip(tag(curve)));
        let [Some(red), Some(green), Some(blue)] = parts else {
            return Ok(None);
        };
        match [red, green, blue].map(|(place, curve)| colour(place, curve)) {
            [Some(first), Some(second), Some(third)] => Ok(Some(Self([first, second, third]))),
            _ => Err("the profile has a curve of a kind that is not read".to_owned()),
        }
    }

    /// A `pixel` of its colours as sRGB, in levels of 255. What is outside the
    /// range is clipped before and after.
    fn to_srgb(&self, pixel: [f32; 3]) -> [f64; 3] {
        let Self(colours) = self;
        let mut light = [0.0_f64; 3];
        for ((curve, place), sample) in colours.iter().zip(pixel) {
            let own = curve.light(f64::from(sample).clamp(0.0, 1.0));
            for (sum, part) in light.iter_mut().zip(place) {
                *sum = own.mul_add(*part, *sum);
            }
        }
        SRGB_OF_XYZ.map(|row| {
            let sum: f64 = row.iter().zip(light).map(|(one, other)| one * other).sum();
            let linear = sum.clamp(0.0, 1.0);
            // The curve of IEC 61966-2-1.
            let sample = if linear <= 0.003_130_8_f64 {
                12.92_f64 * linear
            } else {
                1.055_f64.mul_add(linear.powf(2.4_f64.recip()), -0.055_f64)
            };
            sample * 255.0_f64
        })
    }
}

/// How the `served` samples of a stream are from its reference, `wanted`,
/// converted by the `profile` of both: what is measured, or as an error the
/// fault.
///
/// # Errors
///
/// One is more than [`SERVED`] from it, or there are not as many.
fn beside_converted(served: &[u8], wanted: &[f32], profile: &Matrix) -> Result<String, String> {
    if served.len() != wanted.len() {
        return Err(format!(
            "{} samples are served, {} are in the reference",
            served.len(),
            wanted.len()
        ));
    }
    let right = wanted
        .as_chunks()
        .0
        .iter()
        .flat_map(|pixel| profile.to_srgb(*pixel));
    let furthest = served
        .iter()
        .zip(right)
        .enumerate()
        .map(|(at, (level, exact))| ((f64::from(*level) - exact).abs(), at, *level, exact))
        .max_by(|one, other| one.0.total_cmp(&other.0));
    let (apart, at, level, exact) = furthest.ok_or("no sample is served")?;
    if apart <= SERVED {
        Ok(format!(
            "served within {apart:.2} of a level of its reference converted, of {SERVED}"
        ))
    } else {
        Err(format!(
            "sample {at} is served as {level}, and is {exact:.2} in its reference converted: it \
             may be {SERVED} from it"
        ))
    }
}

/// The samples that are served of a whole `stream`.
///
/// # Errors
///
/// It is refused.
fn served_of(stream: &[u8]) -> Result<Vec<u8>, String> {
    let refused = |refusal| format!("not served here: {refusal}");
    let file = Cursor::new(stream.to_vec());
    let mut master =
        open_master(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default()).map_err(refused)?;
    let picture = decoded_or_refused(master.as_mut())?.map_err(refused)?;
    Ok(picture.data().to_vec())
}

/// What this server makes of a case, beside its reference.
struct Judged {
    /// How far the decode is from it.
    distance: Distance,
    /// How far it may be.
    allowed: Allowance,
    /// The samples of the reference.
    wanted: Vec<f32>,
    /// The profile that the stream holds.
    profile: Option<Vec<u8>>,
}

impl Judged {
    /// How what is served of its `stream` is from the reference converted, or why
    /// nothing is said of that.
    ///
    /// # Errors
    ///
    /// As [`beside_converted`], or it is not served, or [`Matrix::read`] does not
    /// read its profile.
    fn served(&self, stream: &[u8]) -> Result<String, String> {
        let matrix = self.profile.as_deref().map(Matrix::read).transpose()?;
        match matrix.flatten() {
            Some(profile) => beside_converted(&served_of(stream)?, &self.wanted, &profile),
            None => Ok(
                "what is served is not judged: it holds no profile of a matrix and curves"
                    .to_owned(),
            ),
        }
    }
}

/// The decode of `stream`, beside the reference of its case, which is in
/// `directory`.
///
/// # Errors
///
/// The case or a reference of it cannot be read, or the decode is not of the
/// reference's kind at all.
fn judged(run: Run<'_>, directory: &Path, stream: &[u8]) -> Result<Judged, String> {
    let case = Case::of(directory)?;
    let allowed = case.allowed()?;
    // One the publisher does not hold is in the suite itself.
    let reference = |name: &str| {
        case.sha256sums.get(name).map_or_else(
            || read(&directory.join(name)),
            |sha256| fetch(run, &format!("{STORE}/{sha256}"), sha256),
        )
    };
    let ours = stored_samples(stream, Some(&reference("reference.icc")?))
        .map_err(|refusal| format!("not decoded here: {refusal}"))?;
    let picture = reference_in(&reference(PICTURE)?)?;
    let distance = Distance::of(&ours, &picture)?;
    // A file without a profile names its colours by number, and the reference is
    // the profile that another decoder writes for them.
    if let Some(profile) = &ours.profile
        && *profile != reference("original.icc")?
    {
        return Err("the profile in the file is not the reference's".to_owned());
    }
    let (_, wanted) = picture;
    Ok(Judged {
        distance,
        allowed,
        wanted,
        profile: ours.profile,
    })
}

/// Hold this server's decode of every case of the main profile, in the suite's
/// directory `suite`, to the standard's reference.
///
/// Those of `outside` are expected to be further from it than the standard allows, each for its reason,
/// and one that is not is a fault as well. A stream that the suite's directory
/// lacks is read from `fetched`, where [`fetch_streams`] put it, and what is
/// served of it is held to the reference converted.
///
/// # Errors
///
/// The lists of the cases cannot be read.
#[inline]
pub fn check(
    run: Run<'_>,
    suite: &Path,
    outside: &[(&str, &str)],
    fetched: &Path,
) -> Result<Findings, String> {
    let (mut measured, mut faults) = (Vec::new(), Vec::new());
    let mut unmet: BTreeMap<_, _> = outside.iter().copied().collect();
    for name in cases(suite)? {
        let expected = unmet.remove(name.as_str());
        let directory = suite.join(&name);
        let held = directory.join(STREAM);
        let is_fetched = !held.exists();
        let found = read(&if is_fetched {
            fetched.join(&name).join(STREAM)
        } else {
            held
        })
        .and_then(|stream| {
            let case = judged(run, &directory, &stream)?;
            let served = is_fetched.then(|| case.served(&stream));
            Ok((case.distance, case.allowed, served))
        });
        let (distance, allowed, served) = match found {
            Ok(case) => case,
            Err(why) => {
                faults.push(format!("{name}: {why}"));
                continue;
            }
        };
        let line = format!("{name}: {}", distance.beside(allowed));
        match (distance.is_within(allowed), expected) {
            (true, None) => measured.push(line),
            (false, Some(why)) => measured.push(format!("{line}: outside as expected, {why}")),
            (false, None) => faults.push(format!("{line}: further than the standard allows")),
            (true, Some(why)) => faults.push(format!(
                "{line}: it is within: delete its entry from the expected ones (it was there for \
                 {why})"
            )),
        }
        match served {
            Some(Ok(said)) => measured.push(format!("{name}: {said}")),
            Some(Err(fault)) => faults.push(format!("{name}: {fault}")),
            None => {}
        }
    }
    faults.extend(unmet.into_keys().map(|name| {
        format!(
            "{name}: the suite has no case of this name: delete its entry from the expected ones"
        )
    }));
    Ok(Findings::new(measured, faults))
}

/// The weekly audit of the suite, whose cases are in the directory `cases`.
///
/// Each is held to the standard's reference by [`check`]. The streams of
/// `elsewhere`, which are fetched, are held to what judges the others in the gate
/// as well, by [`apart`].
///
/// # Errors
///
/// A stream cannot be fetched, a judge cannot be asked, or as [`check`].
#[inline]
pub fn audit(
    run: Run<'_>,
    cases: &Path,
    references: &Path,
    outside: &[(&str, &str)],
    elsewhere: &[(&str, &str)],
) -> Result<Findings, String> {
    let fetched = TempDir::new().map_err(|err| err.to_string())?;
    fetch_streams(run, elsewhere, fetched.path())?;
    let of_the_standard = check(run, cases, outside, fetched.path())?;
    let judge = |served: Served<'_>| apart(run, cases, references, served);
    let of_the_gate = suite::check(fetched.path(), call, judge, &[])?;
    Ok(of_the_standard.and(of_the_gate))
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Output};

    use super::*;
    use crate::{audit::report, failed, failure_of, line, output, printed, repository};

    /// A small case, whose stream holds the profile that its samples are in.
    const CASE: &str = "grayscale_jpeg";

    /// The SHA-256 of that profile, by the case's own `test.json`.
    const PROFILE: &str = "78001f4bf342ecf417b8dac5e3c7cf8da3ee25701951bc2a7e0868bc6dc81cac";

    /// How far a decoder may be from the reference in the tests of one sample.
    const PEAK: Allowance = Allowance {
        rms_error: 1.0,
        peak_error: 0.004,
    };

    /// A case whose stream holds a profile of a matrix and curves, which turns
    /// its channels round.
    const TURNED: &str = "bench_oriented_brg";

    /// The stream of `case`.
    fn stream_of(case: &str) -> Vec<u8> {
        let path = format!("vendor/jxl-conformance/testcases/{case}/input.jxl");
        read(&repository(&path)).expect("the stream")
    }

    /// The stream of [`CASE`].
    fn stream() -> Vec<u8> {
        stream_of(CASE)
    }

    /// The profile that the stream of `case` holds.
    fn profile_of(case: &str) -> Result<Vec<u8>, String> {
        let held = stored_samples(&stream_of(case), None).map_err(|err| err.to_string())?;
        held.profile.ok_or_else(|| "it holds no profile".to_owned())
    }

    /// The publisher's answer: the profile of [`CASE`], whatever is asked.
    fn publisher(_: &mut Command) -> Result<Output, String> {
        Ok(Output {
            stdout: profile_of(CASE)?,
            ..printed("")
        })
    }

    /// A `NumPy` file of one picture of this `shape`.
    fn numpy([height, width, channels]: [usize; 3], samples: &[f32]) -> Vec<u8> {
        let said = format!(
            "{{'descr': '<f4', 'fortran_order': False, 'shape': (1, {height}, {width}, \
             {channels}), }}\n"
        );
        let mut file = b"\x93NUMPY\x01\x00".to_vec();
        file.extend(
            u16::try_from(said.len())
                .expect("it is short")
                .to_le_bytes(),
        );
        file.extend(said.into_bytes());
        file.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
        file
    }

    /// A suite of [`CASE`] alone, whose reference is this server's own decode,
    /// as `changed` leaves its shape and its samples. The publisher holds the
    /// profiles that `sums` names.
    fn suite_of(changed: fn(&mut [usize; 3], &mut [f32]), sums: &str) -> TempDir {
        suite_of_case(CASE, changed, sums)
    }

    /// The same of the case `name` alone.
    fn suite_of_case(
        name: &str,
        changed: impl Fn(&mut [usize; 3], &mut [f32]),
        sums: &str,
    ) -> TempDir {
        let suite = TempDir::new().expect("a scratch directory");
        let case = suite.path().join(name);
        fs::create_dir_all(&case).expect("a directory");
        let stream = stream_of(name);
        let mut held = stored_samples(&stream, None).expect("the stream decodes");
        changed(&mut held.shape, &mut held.samples);
        for (part, contents) in [
            ("input.jxl", stream),
            ("reference_image.npy", numpy(held.shape, &held.samples)),
            (
                "test.json",
                format!(
                    r#"{{"frames": [{{"rms_error": 0.001, "peak_error": 0.001}}],
                    "sha256sums": {{{sums}}}}}"#
                )
                .into_bytes(),
            ),
        ] {
            fs::write(case.join(part), contents).expect("a file");
        }
        for list in LISTS {
            fs::write(suite.path().join(list), format!("{name}\n")).expect("a list");
        }
        suite
    }

    /// Both profiles of [`CASE`], by the hash of the one that it holds.
    fn sums() -> String {
        format!(r#""original.icc": "{PROFILE}", "reference.icc": "{PROFILE}""#)
    }

    /// The one fault of the audit of `suite` by what `run` answers.
    fn fault(run: Run<'_>, suite: &TempDir) -> String {
        let found = check(run, suite.path(), &[], suite.path()).expect("the suite is judged");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let passed = report(Ok(found), &mut out, &mut err, None);
        assert!(!passed.expect("a report"), "no fault");
        assert_eq!(out, b"", "nothing was within the allowance");
        String::from_utf8(err).expect("text")
    }

    #[test]
    fn a_sample_further_than_the_peak_is_outside() {
        let wanted = [0.25_f32; 12];
        for (change, is_within) in [
            (0.003, true),
            (-0.003, true),
            (0.005, false),
            (-0.005, false),
        ] {
            let mut ours = wanted;
            if let Some(sample) = ours.get_mut(7) {
                *sample += change;
            }
            let distance = Distance::between(&ours, &wanted, 3);
            assert_eq!(
                distance.is_within(PEAK),
                is_within,
                "{change}: {distance:?}"
            );
        }
    }

    /// Two of the four samples of the second channel are 0.5 away: the root of
    /// the mean of 0.25, 0.25, 0 and 0. Over every channel it would be less.
    #[test]
    fn the_mean_is_of_the_channel_where_it_is_largest() {
        let ours = [0.0, 0.5, 0.0, 0.0, -0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let distance = Distance::between(&ours, &[0.0; 12], 3);
        let wanted = Distance {
            rms: 0.125_f64.sqrt(),
            peak: 0.5,
        };
        assert_eq!(distance, wanted);
        for (rms_error, is_within) in [(0.36_f64, true), (0.35_f64, false)] {
            let allowed = Allowance {
                rms_error,
                peak_error: 0.5,
            };
            assert_eq!(distance.is_within(allowed), is_within, "{rms_error}");
        }
    }

    #[test]
    fn what_is_no_number_is_outside() {
        let distance = Distance::between(&[f32::NAN, 0.0], &[0.0; 2], 1);
        assert!(!distance.is_within(PEAK), "{distance:?}");
    }

    #[test]
    fn the_first_of_several_frames_is_read() {
        let mut file = b"\x93NUMPY\x01\x00\x44\x00".to_vec();
        file.extend(b"{'descr': '<f4', 'fortran_order': False, 'shape': (2, 1, 2, 1), }  \n");
        for sample in [0.5_f32, 0.25, 9.0, 9.0] {
            file.extend(sample.to_le_bytes());
        }
        assert_eq!(first_picture(&file), Ok(([1, 2, 1], vec![0.5, 0.25])));
        file.truncate(file.len() - 9);
        assert_eq!(
            first_picture(&file),
            Err("it ends before its first picture does".to_owned())
        );
    }

    #[test]
    fn another_kind_of_file_is_refused() {
        assert_eq!(
            first_picture(b"no picture"),
            Err("it is no NumPy file of version 1".to_owned())
        );
        for (said, why) in [
            (
                "{'descr': '<f8', 'fortran_order': False, 'shape': (1, 1, 1, 1)}",
                "it does not hold 32-bit floats by rows: ",
            ),
            (
                "{'descr': '<f4', 'fortran_order': True, 'shape': (1, 1, 1, 1)}",
                "it does not hold 32-bit floats by rows: ",
            ),
            (
                "{'descr': '<f4', 'fortran_order': False, 'shape': (1, 1, 1)}",
                "it is not of frames of pictures: ",
            ),
        ] {
            let mut file = b"\x93NUMPY\x01\x00".to_vec();
            file.extend(
                u16::try_from(said.len())
                    .expect("it is short")
                    .to_le_bytes(),
            );
            file.extend(said.as_bytes());
            assert_eq!(first_picture(&file), Err(format!("{why}{said}")));
        }
    }

    #[test]
    fn a_case_within_the_allowance_passes() {
        let suite = suite_of(|_, _| {}, &sums());
        let found =
            check(&publisher, suite.path(), &[], suite.path()).expect("the suite is judged");
        let measured = format!("{CASE}: rms 0.0e0 of 1.0e-3, peak 0.0e0 of 1.0e-3");
        assert_eq!(found, Findings::new(vec![measured], Vec::new()));
    }

    #[test]
    fn a_case_past_the_allowance_is_named() {
        let changed = |_: &mut [usize; 3], samples: &mut [f32]| {
            if let Some(sample) = samples.first_mut() {
                *sample += 0.5;
            }
        };
        let said = fault(&publisher, &suite_of(changed, &sums()));
        assert!(
            said.starts_with(&format!("{CASE}: rms "))
                && said.ends_with(", peak 5.0e-1 of 1.0e-3: further than the standard allows\n"),
            "{said}"
        );
    }

    #[test]
    fn a_case_that_is_expected_outside_is_held_to_it() {
        let further = |_: &mut [usize; 3], samples: &mut [f32]| {
            if let Some(sample) = samples.first_mut() {
                *sample += 0.5;
            }
        };
        let listed = [(CASE, "a fault")];
        let outside = suite_of(further, &sums());
        let found = check(&publisher, outside.path(), &listed, outside.path())
            .expect("the suite is judged");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let passed = report(Ok(found), &mut out, &mut err, None);
        assert!(
            passed.expect("a report"),
            "{}",
            String::from_utf8_lossy(&err)
        );
        let said = String::from_utf8(out).expect("text");
        assert!(said.ends_with(": outside as expected, a fault\n"), "{said}");

        let within = suite_of(|_, _| {}, &sums());
        let line = format!("{CASE}: rms 0.0e0 of 1.0e-3, peak 0.0e0 of 1.0e-3");
        let entry = "delete its entry from the expected ones";
        assert_eq!(
            check(
                &publisher,
                within.path(),
                &[(CASE, "a fault"), ("gone", "a fault")],
                within.path()
            ),
            Ok(Findings::new(
                Vec::new(),
                vec![
                    format!("{line}: it is within: {entry} (it was there for a fault)"),
                    format!("gone: the suite has no case of this name: {entry}"),
                ]
            ))
        );
    }

    #[test]
    fn a_picture_of_other_sides_is_named() {
        let other = |shape: &mut [usize; 3], _: &mut [f32]| *shape = [100, 400, 1];
        assert_eq!(
            fault(&publisher, &suite_of(other, &sums())),
            format!(
                "{CASE}: rows, columns and channels are [200, 200, 1] here, [100, 400, 1] in the \
                 reference\n"
            )
        );
    }

    #[test]
    fn a_case_that_does_not_decode_is_named() {
        let suite = suite_of(|_, _| {}, &sums());
        fs::write(suite.path().join(CASE).join("input.jxl"), "no picture").expect("a file");
        let said = fault(&publisher, &suite);
        assert!(
            said.starts_with(&format!("{CASE}: not decoded here: ")),
            "{said}"
        );
    }

    #[test]
    fn a_profile_that_is_not_the_reference_s_is_named() {
        // The SHA-256 of `abc` (FIPS 180-4's own example).
        let another = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let run = |asked: &mut Command| {
            if line(asked).ends_with(another) {
                Ok(printed("abc"))
            } else {
                publisher(asked)
            }
        };
        let sums = sums().replacen(PROFILE, another, 1);
        assert_eq!(
            fault(&run, &suite_of(|_, _| {}, &sums)),
            format!("{CASE}: the profile in the file is not the reference's\n")
        );
    }

    #[test]
    fn a_reference_that_is_not_fetched_is_named() {
        let down = |asked: &mut Command| {
            assert!(
                line(asked).ends_with(&format!(" {STORE}/{PROFILE}")),
                "{asked:?}"
            );
            Ok(failed("curl: (22) 503"))
        };
        assert_eq!(
            fault(&down, &suite_of(|_, _| {}, &sums())),
            format!(
                "{CASE}: {STORE}/{PROFILE}: {}\n",
                failure_of("curl", "curl: (22) 503")
            )
        );
    }

    #[test]
    fn a_stream_that_is_elsewhere_is_fetched() {
        // The SHA-256 of `abc` (FIPS 180-4's own example).
        let sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let asked_for = |asked: &mut Command| {
            let address = format!(" {REPOSITORY}/{CASE}/input.jxl");
            assert!(line(asked).ends_with(&address), "{asked:?}");
            Ok(printed("abc"))
        };
        let fetched = TempDir::new().expect("a scratch directory");
        let listed = [(CASE, sha256), ("grayscale_jpeg_5", sha256)];
        assert_eq!(fetch_streams(&asked_for, &listed, fetched.path()), Ok(()));
        for (name, _) in listed {
            assert_eq!(
                read(&fetched.path().join(name).join(STREAM)),
                Ok(b"abc".to_vec())
            );
        }
        let case = fetched.path().join(CASE);
        let in_the_way = fetch_streams(&asked_for, &[(CASE, sha256)], &case.join(STREAM));
        let failure = in_the_way.expect_err("a file is no directory");
        let place = case.join(STREAM).join(CASE).display().to_string();
        assert!(failure.starts_with(&format!("{place}: ")), "{failure}");

        // The suite's own is read first.
        let suite = suite_of(|_, _| {}, &sums());
        let of_the_suite = check(&publisher, suite.path(), &[], fetched.path());
        let measured = format!("{CASE}: rms 0.0e0 of 1.0e-3, peak 0.0e0 of 1.0e-3");
        assert_eq!(of_the_suite, Ok(Findings::new(vec![measured], Vec::new())));
        fs::remove_file(suite.path().join(CASE).join(STREAM)).expect("the stream was there");
        let found = check(&publisher, suite.path(), &[], fetched.path()).expect("it is judged");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let passed = report(Ok(found), &mut out, &mut err, None);
        assert!(!passed.expect("a report"), "`abc` is no picture");
        let said = String::from_utf8(err).expect("text");
        assert!(
            said.starts_with(&format!("{CASE}: not decoded here: ")),
            "{said}"
        );
    }

    /// The stream is not in the suite's own directory, so it is served. One sample
    /// of the reference is moved by so many levels, which its conversion keeps.
    #[test]
    fn a_stream_served_a_level_from_its_converted_reference_is_named() {
        let sum = {
            let directory = repository("vendor/jxl-conformance/testcases").join(TURNED);
            let case = Case::of(&directory).expect("the case");
            case.sha256("original.icc").expect("its profile").to_owned()
        };
        let sums = format!(r#""original.icc": "{sum}", "reference.icc": "{sum}""#);
        let run = |_: &mut Command| {
            Ok(Output {
                stdout: profile_of(TURNED)?,
                ..printed("")
            })
        };
        for (levels, is_named) in [(0.0, false), (2.0, true), (-2.0, true)] {
            let moved = |_: &mut [usize; 3], samples: &mut [f32]| {
                let middle = samples
                    .iter_mut()
                    .find(|sample| (0.25..0.75).contains(*sample));
                *middle.expect("the picture has one") += levels / 255.0;
            };
            let suite = suite_of_case(TURNED, moved, &sums);
            let fetched = TempDir::new().expect("a scratch directory");
            fs::rename(suite.path().join(TURNED), fetched.path().join(TURNED))
                .expect("the case is moved");
            fs::create_dir_all(suite.path().join(TURNED)).expect("a directory");
            for file in ["test.json", PICTURE] {
                let place = Path::new(TURNED).join(file);
                fs::copy(fetched.path().join(&place), suite.path().join(&place)).expect("a copy");
            }
            let found = check(&run, suite.path(), &[], fetched.path()).expect("it is judged");
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let passed = report(Ok(found), &mut out, &mut err, None).expect("a report");
            assert_eq!(passed, !is_named, "{levels}");
            let said = String::from_utf8(if is_named { err } else { out }).expect("text");
            let last = said.lines().last().expect("a line");
            let (start, end) = if is_named {
                (
                    "sample ",
                    " in its reference converted: it may be 1 from it",
                )
            } else {
                (
                    "served within 0.",
                    " of a level of its reference converted, of 1",
                )
            };
            assert!(
                last.starts_with(&format!("{TURNED}: {start}")) && last.ends_with(end),
                "{levels}: {last}"
            );
        }
    }

    #[test]
    fn a_stream_without_a_matrix_and_curves_is_said_not_to_be_judged() {
        for profile in [None, Some(profile_of(CASE).expect("a profile"))] {
            let case = Judged {
                distance: Distance {
                    rms: 0.0,
                    peak: 0.0,
                },
                allowed: PEAK,
                wanted: Vec::new(),
                profile,
            };
            assert_eq!(
                case.served(&stream()),
                Ok(
                    "what is served is not judged: it holds no profile of a matrix and curves"
                        .to_owned()
                )
            );
        }
    }

    /// A white of a level less than it may be passes, and one more is named.
    #[test]
    fn what_is_served_is_held_to_as_many_samples_within_a_level() {
        let profile = Matrix::read(&profile_of(TURNED).expect("a profile"))
            .expect("it is read")
            .expect("it is a matrix and curves");
        let held = |served: &[u8]| beside_converted(served, &[1.0; 3], &profile);
        assert_eq!(
            held(&[255; 2]),
            Err("2 samples are served, 3 are in the reference".to_owned())
        );
        let passed = held(&[255; 3]).expect("it is white");
        assert!(passed.starts_with("served within 0.0"), "{passed}");
        let named = held(&[255, 253, 255]).expect_err("it is two levels off");
        assert!(
            named.starts_with("sample 1 is served as 253, and is 25"),
            "{named}"
        );
        assert_eq!(
            beside_converted(&[], &[], &profile),
            Err("no sample is served".to_owned())
        );
    }

    /// The line and the power of Rec. 709's curve, and a table that is straight
    /// between its points.
    #[test]
    fn a_curve_gives_the_light_of_a_sample() {
        let number = |value: f64| {
            let whole = (value * 65_536.0_f64).round().to_string();
            whole.parse::<i32>().expect("a whole number").to_be_bytes()
        };
        let numbers = [2.0_f64, 0.75_f64, 0.25_f64, 0.125_f64, 0.5_f64]
            .map(number)
            .concat();
        let power = [b"para\0\0\0\0\0\x03\0\0".to_vec(), numbers].concat();
        let table = b"curv\0\0\0\0\0\0\0\x03\0\0\x33\x33\xFF\xFF".to_vec();
        for (tag, sample, light) in [
            (&power, 0.25_f64, 0.031_25_f64),
            (&power, 0.5_f64, 0.390_625_f64),
            (&power, 1.0_f64, 1.0_f64),
            (&table, 0.0_f64, 0.0_f64),
            (&table, 0.25_f64, 0.1_f64),
            (&table, 0.5_f64, 0.2_f64),
            (&table, 0.75_f64, 0.6_f64),
            (&table, 1.0_f64, 1.0_f64),
        ] {
            let made = Curve::read(tag).expect("it is read").light(sample);
            assert!((made - light).abs() < 1e-9_f64, "{sample}: {made}, {light}");
        }
    }

    #[test]
    fn a_curve_of_another_kind_is_not_read() {
        let power = b"para\0\0\0\0\0\x00\0\0\0\x01\0\0".as_slice();
        for tag in [
            power,
            b"curv\0\0\0\0\0\0\0\0",
            b"curv\0\0\0\0\0\0\0\x01\x02\x33",
            b"curv\0\0\0\0\0\0\0\x03\0\0\xFF\xFF",
            b"text",
        ] {
            assert_eq!(Curve::read(tag), None, "{tag:?}");
        }
        let mut profile = profile_of(TURNED).expect("a profile");
        while let Some(at) = profile.windows(4).position(|name| name == b"curv") {
            *profile.get_mut(at).expect("it was found") = b'-';
        }
        assert_eq!(
            Matrix::read(&profile).map(|read| read.is_some()),
            Err("the profile has a curve of a kind that is not read".to_owned())
        );
    }

    /// The same stream as a case that is expected to be apart, and is not, and as
    /// one that is not expected to be. The first is then a difference.
    #[test]
    fn a_case_that_is_no_longer_apart_in_the_gate_is_named() {
        let suite = TempDir::new().expect("a scratch directory");
        let from = repository("vendor/jxl-conformance/testcases").join(CASE);
        for name in ["alpha_premultiplied", CASE] {
            let case = suite.path().join(name);
            fs::create_dir_all(&case).expect("a directory");
            for file in [STREAM, "test.json"] {
                fs::copy(from.join(file), case.join(file)).expect("a copy");
            }
        }
        let judge = |served: Served<'_>| apart(&output, suite.path(), suite.path(), served);
        assert_eq!(
            suite::check(suite.path(), call, judge, &[]),
            Ok(Findings::new(
                vec![
                    "alpha_premultiplied/test.json: passed over: it is no picture of the suite"
                        .to_owned(),
                    format!("{CASE}/test.json: passed over: it is no picture of the suite"),
                    "1 sound served as judged, 0 broken refused, 0 sound refused as expected, 1 \
                     faults"
                        .to_owned(),
                ],
                vec![
                    "alpha_premultiplied/input.jxl: it is no longer apart: delete its entry from \
                     the expected ones (it was there for upstream, `jxl-color` 0.11.0, \
                     `linear_to_srgb`)"
                        .to_owned()
                ]
            ))
        );
    }

    #[test]
    fn a_stream_is_sound_and_no_other_file_is_called_anything() {
        assert_eq!(call("testcases/spot/input.jxl"), Some(Call::Sound));
        assert_eq!(call("testcases/spot/test.json"), None);
    }

    /// A stream that is fetched is held twice, and what either finds is said.
    #[test]
    fn the_audit_says_what_both_of_its_parts_find() {
        let stream_sum = "346cc92b55864b0efb9f85cdddd02b586473ff18b03718e5a02fa03cb3e86844";
        let recorded = |asked: &mut Command| {
            if line(asked).ends_with(&format!("/{CASE}/{STREAM}")) {
                Ok(Output {
                    stdout: stream(),
                    ..printed("")
                })
            } else if asked.get_program() == "curl" {
                publisher(asked)
            } else {
                output(asked)
            }
        };
        let judged = |suite: &TempDir| {
            let cases = suite.path();
            audit(&recorded, cases, cases, &[], &[(CASE, stream_sum)])
        };
        let of_the_gate = "1 sound served as judged, 0 broken refused, 0 sound refused as \
                           expected, 0 faults";
        let case = format!("{CASE}: rms 0.0e0 of 1.0e-3, peak 0.0e0 of 1.0e-3");
        assert_eq!(
            judged(&suite_of(|_, _| {}, &sums())),
            Ok(Findings::new(
                vec![case, of_the_gate.to_owned()],
                Vec::new()
            ))
        );
        let other = |shape: &mut [usize; 3], _: &mut [f32]| *shape = [100, 400, 1];
        let sides = "rows, columns and channels are [200, 200, 1] here, [100, 400, 1] in the \
                     reference";
        assert_eq!(
            judged(&suite_of(other, &sums())),
            Ok(Findings::new(
                vec![of_the_gate.to_owned()],
                vec![format!("{CASE}: {sides}")]
            ))
        );
    }

    #[test]
    fn a_suite_of_no_case_is_no_pass() {
        let suite = TempDir::new().expect("a scratch directory");
        let missing =
            check(&publisher, suite.path(), &[], suite.path()).expect_err("there is no list");
        assert!(missing.contains("main_level5.txt: "), "{missing}");
        for list in LISTS {
            fs::write(suite.path().join(list), "").expect("a list");
        }
        assert_eq!(
            check(&publisher, suite.path(), &[], suite.path()),
            Err(format!("{}: no case to judge", suite.path().display()))
        );
    }
}
