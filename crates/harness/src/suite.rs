// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Whether a decoder's test suite is decoded as the suite says it is.
//!
//! A suite is a directory of files that a format's own project, or somebody
//! else who knows it, made to try decoders with. It calls each file sound or
//! broken. Every sound one is to be served, with the picture that the suite's
//! own judge says it has, and every broken one is to be refused.
//!
//! A sound file that is refused is named in the suite's list of refusals, with
//! the reason, and the match is exact: one that is not in the list is a fault,
//! and so is an entry whose file is served.
//!
//! Nothing is passed over in silence. A file that was not held to anything has
//! a line of its own.

extern crate alloc;

use alloc::collections::BTreeMap;
use core::fmt;
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use iiif_core::{
    codec::{CodecError, DEFAULT_MAX_DECODE_PIXELS, open_master},
    colour::Engine,
    image::Raster,
};

use crate::{
    audit::Findings,
    vote::{Stop, decoded_or_refused},
};

/// What a suite says of one of its files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a suite that calls a file neither has nothing to hold it to, and \
              says so with `None`"
)]
pub enum Call {
    /// A decoder is to read it.
    Sound,
    /// A decoder is to refuse it.
    Broken,
}

/// A sound file that is served.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct Served<'file> {
    /// Where it is.
    pub path: &'file Path,
    /// What it holds.
    pub bytes: &'file [u8],
    /// The whole picture that is served of it.
    pub picture: &'file Raster,
}

/// Why a sound file is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    /// The design spec's source-format matrix rejects its kind, in this line.
    ByDesign(&'static str),
    /// A library has a fault, which this row of iiif-server#423 records.
    Upstream(&'static str),
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ByDesign(line) => write!(f, "by design, {line}"),
            Self::Upstream(row) => write!(f, "upstream, {row}"),
        }
    }
}

/// A sound file that is expected to be refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    /// The file, as [`check`] names it.
    name: &'static str,
    /// Why it is refused.
    reason: Reason,
}

impl Refusal {
    /// The refusal of the file `name`, whose kind this `line` of the design
    /// spec's source-format matrix rejects.
    #[inline]
    #[must_use = "this only makes the entry: a suite is held to a list of them"]
    pub const fn by_design(name: &'static str, line: &'static str) -> Self {
        Self {
            name,
            reason: Reason::ByDesign(line),
        }
    }

    /// The refusal of the file `name` for a library's fault, which this `row` of
    /// iiif-server#423 records.
    #[inline]
    #[must_use = "this only makes the entry: a suite is held to a list of them"]
    pub const fn upstream(name: &'static str, row: &'static str) -> Self {
        Self {
            name,
            reason: Reason::Upstream(row),
        }
    }
}

/// Hold every file under `directory` to what its suite says of it.
///
/// A file is named by its path from there, with `/` between its parts. `call`
/// takes that name, and gives nothing for a file that is no picture of the
/// suite. `judge` says how a sound file that is served differs from what the
/// suite, or another decoder, makes of it, or `None` where it does not.
/// `refusals` are the sound files that are expected to be refused.
///
/// # Errors
///
/// A file cannot be read, the judge cannot be asked, or the suite calls no file
/// sound or broken.
#[inline]
pub fn check<C, J>(
    directory: &Path,
    call: C,
    judge: J,
    refusals: &[Refusal],
) -> Result<Findings, String>
where
    C: Fn(&str) -> Option<Call>,
    J: Fn(Served<'_>) -> Result<Option<String>, Stop>,
{
    let engine = Engine::default();
    let (mut said, mut faults) = (Vec::new(), Vec::new());
    let (mut sound, mut broken, mut expected) = (0_u32, 0_u32, 0_u32);
    let mut unmet: BTreeMap<_, _> = refusals
        .iter()
        .map(|refusal| (refusal.name, refusal.reason))
        .collect();
    for (name, path) in files_under(directory)? {
        let failed = |what: String| format!("{name}: {what}");
        let Some(called) = call(&name) else {
            said.push(failed(
                "passed over: it is no picture of the suite".to_owned(),
            ));
            continue;
        };
        let served = picture_of(&path, &engine).map_err(failed)?;
        let reason = match called {
            Call::Sound => unmet.remove(name.as_str()),
            Call::Broken => None,
        };
        match (called, served, reason) {
            (Call::Broken, Err(_), _) => broken = broken.saturating_add(1),
            (Call::Broken, Ok(_), _) => {
                faults.push(failed(
                    "the suite calls it broken, and it is served".to_owned(),
                ));
            }
            (Call::Sound, Err(refusal), Some(why)) => {
                expected = expected.saturating_add(1);
                said.push(failed(format!("refused as expected ({why}): {refusal}")));
            }
            (Call::Sound, Err(refusal), None) => {
                faults.push(failed(format!(
                    "the suite calls it sound, and it is refused: {refusal}"
                )));
            }
            (Call::Sound, Ok(_), Some(why)) => faults.push(failed(format!(
                "it is served: delete its entry from the expected refusals (it was there {why})"
            ))),
            (Call::Sound, Ok(picture), None) => {
                let bytes = fs::read(&path).map_err(|err| failed(err.to_string()))?;
                let judged = judge(Served {
                    path: &path,
                    bytes: &bytes,
                    picture: &picture,
                });
                match judged {
                    Ok(None) => sound = sound.saturating_add(1),
                    Ok(Some(apart)) => faults.push(failed(apart)),
                    Err(Stop::Failed(words)) => {
                        faults.push(failed(format!(
                            "it is served, and its judge refuses it: {words}"
                        )));
                    }
                    Err(Stop::Broken(words)) => return Err(failed(words)),
                }
            }
        }
    }
    faults.extend(unmet.into_keys().map(|name| {
        format!("{name}: the suite has no sound file of this name: delete its entry from the expected refusals")
    }));
    if (sound, broken, expected) == (0, 0, 0) && faults.is_empty() {
        return Err(format!(
            "{}: no file that the suite calls sound or broken",
            directory.display()
        ));
    }
    said.push(format!(
        "{sound} sound served as judged, {broken} broken refused, {expected} sound refused as \
         expected, {} faults",
        faults.len()
    ));
    Ok(Findings::new(said, faults))
}

/// The whole picture that is served of the file at `path`, or why it is refused.
///
/// # Errors
///
/// The file cannot be opened, or no request for it can be made.
fn picture_of(path: &Path, engine: &Engine) -> Result<Result<Raster, CodecError>, String> {
    let file = File::open(path).map_err(|err| err.to_string())?;
    match open_master(file, DEFAULT_MAX_DECODE_PIXELS, engine) {
        Ok(mut master) => decoded_or_refused(master.as_mut()),
        Err(refusal) => Ok(Err(refusal)),
    }
}

/// Every file under `directory`, by its path from there with `/` between its
/// parts, on every platform.
///
/// # Errors
///
/// A directory cannot be listed.
fn files_under(directory: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut found = BTreeMap::new();
    let mut unread = vec![(String::new(), directory.to_owned())];
    while let Some((prefix, listed)) = unread.pop() {
        let failed = |err: io::Error| format!("{}: {err}", listed.display());
        for entry in fs::read_dir(&listed).map_err(failed)? {
            let path = entry.map_err(failed)?.path();
            let own = path.file_name().unwrap_or_default().to_string_lossy();
            let name = format!("{prefix}{own}");
            if path.is_dir() {
                unread.push((format!("{name}/"), path));
            } else {
                found.insert(name, path);
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::{audit::report, repository};

    /// A fixture that is served.
    const SOUND: &str = "rgb_plain.png";

    /// One that opens and does not decode.
    const BROKEN: &str = "cut_rgb.png";

    /// The words of its refusal.
    const CUT: &str = "corrupt master: PNG decode: unexpected end of file";

    /// One that does not open.
    const UNREAD: &str = "gray_12_bit.jpg";

    /// The words of its refusal.
    const DEEP: &str = "unsupported master: a JPEG of 12-bit samples \u{2014} export it again from \
                        its source";

    /// A judge that finds every picture right.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the runner takes a judge that may find a difference or fail"
    )]
    const fn agrees(_: Served<'_>) -> Result<Option<String>, Stop> {
        Ok(None)
    }

    /// What the suite of the tests says of the file `name`: one in the directory
    /// `sound` or `broken` is that, and any other is no picture.
    fn by_directory(name: &str) -> Option<Call> {
        match name.split_once('/')?.0 {
            "sound" => Some(Call::Sound),
            "broken" => Some(Call::Broken),
            _ => None,
        }
    }

    /// A suite that holds copies of fixtures, each under a name.
    fn suite_of(files: &[(&str, &str)]) -> TempDir {
        let scratch = TempDir::new().expect("a scratch directory");
        for (name, source) in files {
            let path = scratch.path().join(name);
            fs::create_dir_all(path.parent().expect("it is in the suite")).expect("a directory");
            fs::copy(repository("tests/fixtures").join(source), path).expect("the file is copied");
        }
        scratch
    }

    /// Whether a suite of these `files` passes, and the lines of what is said and
    /// of what is at fault.
    fn held(
        files: &[(&str, &str)],
        judge: impl Fn(Served<'_>) -> Result<Option<String>, Stop>,
        refusals: &[Refusal],
    ) -> (bool, Vec<String>, Vec<String>) {
        let suite = suite_of(files);
        let found = check(suite.path(), by_directory, judge, refusals);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let passed = report(found, &mut out, &mut err, None).expect("the report is written");
        let lines = |written| {
            String::from_utf8(written)
                .expect("text")
                .lines()
                .map(str::to_owned)
                .collect()
        };
        (passed, lines(out), lines(err))
    }

    #[test]
    fn a_suite_whose_files_are_as_it_says_passes_and_each_one_passed_over_is_named() {
        assert_eq!(
            held(
                &[
                    ("sound/one.png", SOUND),
                    ("sound/deeper/two.png", SOUND),
                    ("broken/one.png", BROKEN),
                    ("LICENSE", "PROVENANCE.md"),
                ],
                agrees,
                &[],
            ),
            (
                true,
                vec![
                    "LICENSE: passed over: it is no picture of the suite".to_owned(),
                    "2 sound served as judged, 1 broken refused, 0 sound refused as expected, 0 \
                     faults"
                        .to_owned(),
                ],
                vec![],
            )
        );
    }

    #[test]
    fn a_sound_file_that_is_refused_and_not_expected_to_be_is_at_fault_by_name() {
        // Of the two, one does not open and the other does not decode.
        assert_eq!(
            held(
                &[("sound/a.png", BROKEN), ("sound/b.png", UNREAD)],
                agrees,
                &[],
            ),
            (
                false,
                vec![
                    "0 sound served as judged, 0 broken refused, 0 sound refused as expected, 2 \
                     faults"
                        .to_owned(),
                ],
                vec![
                    format!("sound/a.png: the suite calls it sound, and it is refused: {CUT}"),
                    format!("sound/b.png: the suite calls it sound, and it is refused: {DEEP}"),
                ],
            )
        );
    }

    #[test]
    fn a_sound_file_that_is_expected_to_be_refused_is_named_with_the_reason() {
        assert_eq!(
            held(
                &[("sound/a.png", BROKEN), ("sound/b.png", BROKEN)],
                agrees,
                &[
                    Refusal::by_design("sound/a.png", "the line of it"),
                    Refusal::upstream("sound/b.png", "png#1"),
                ],
            ),
            (
                true,
                vec![
                    format!("sound/a.png: refused as expected (by design, the line of it): {CUT}"),
                    format!("sound/b.png: refused as expected (upstream, png#1): {CUT}"),
                    "0 sound served as judged, 0 broken refused, 2 sound refused as expected, 0 \
                     faults"
                        .to_owned(),
                ],
                vec![],
            )
        );
    }

    #[test]
    fn an_expected_refusal_that_is_served_is_an_entry_to_delete() {
        assert_eq!(
            held(
                &[("sound/a.png", SOUND)],
                agrees,
                &[Refusal::upstream("sound/a.png", "png#1")],
            )
            .2,
            [
                "sound/a.png: it is served: delete its entry from the expected refusals (it was \
                 there upstream, png#1)"
            ]
        );
    }

    /// A broken file is refused without an entry.
    #[test]
    fn an_expected_refusal_of_no_sound_file_is_an_entry_to_delete() {
        let refusals = ["broken/a.png", "sound/gone.png"]
            .map(|name| Refusal::by_design(name, "the line of it"));
        assert_eq!(
            held(&[("broken/a.png", BROKEN)], agrees, &refusals).2,
            ["broken/a.png", "sound/gone.png"].map(|name| format!(
                "{name}: the suite has no sound file of this name: delete its entry from the \
                 expected refusals"
            ))
        );
    }

    #[test]
    fn a_broken_file_that_is_served_is_at_fault_by_name() {
        assert_eq!(
            held(&[("broken/a.png", SOUND)], agrees, &[]).2,
            ["broken/a.png: the suite calls it broken, and it is served"]
        );
    }

    /// The judge is given the file and the picture that is served of it.
    #[test]
    fn a_picture_the_judge_finds_wrong_or_does_not_read_is_at_fault_by_name() {
        let files = [("sound/a.png", SOUND), ("sound/b.png", SOUND)];
        let judge = |served: Served<'_>| {
            assert_eq!(
                fs::read(served.path).map_err(|err| err.kind()),
                Ok(served.bytes.to_vec())
            );
            let size = (served.picture.width(), served.picture.height());
            if served.path.ends_with("a.png") {
                Ok(Some(format!("{size:?} is wrong")))
            } else {
                Err(Stop::Failed("no such chunk".to_owned()))
            }
        };
        assert_eq!(
            held(&files, judge, &[]).2,
            [
                "sound/a.png: (512, 384) is wrong",
                "sound/b.png: it is served, and its judge refuses it: no such chunk",
            ]
        );
    }

    #[test]
    fn a_judge_that_cannot_be_asked_ends_the_check() {
        let judge = |_: Served<'_>| Err(Stop::Broken("no such program".to_owned()));
        assert_eq!(
            held(&[("sound/a.png", SOUND)], judge, &[]),
            (
                false,
                vec![],
                vec!["sound/a.png: no such program".to_owned()]
            )
        );
    }

    #[test]
    fn a_suite_of_no_picture_does_not_pass() {
        let suite = suite_of(&[("README", "PROVENANCE.md")]);
        assert_eq!(
            check(suite.path(), by_directory, agrees, &[]),
            Err(format!(
                "{}: no file that the suite calls sound or broken",
                suite.path().display()
            ))
        );
    }

    #[test]
    fn a_directory_that_is_not_there_is_named() {
        let suite = suite_of(&[]);
        let absent = suite.path().join("absent");
        let failure = check(&absent, by_directory, agrees, &[]).expect_err("it is not there");
        assert!(
            failure.starts_with(&format!("{}: ", absent.display())),
            "{failure}"
        );
    }
}
