// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Whether the WebP project's test data is decoded as the project's own decoder
//! decodes it.
//!
//! The project states no terms for the data, so it is not in this repository: a
//! tracked list has where it is and the SHA-256 of each file, by which it is
//! fetched.
//!
//! The project's scripts call no file broken. They hold `dwebp` to a picture of
//! each that they name, of which the data has the MD5, or the picture itself
//! where many files are of one. What is held to it here is the samples as they
//! are stored: with their alpha where the file's header says that it has alpha,
//! and as an opaque picture where it says that it has none. The picture that is
//! served is held to libvips's by the vote.

extern crate alloc;

use alloc::collections::BTreeMap;
use std::{fs, path::Path};

use iiif_core::codec::simple::stored_samples_of_a_webp;
use md5::{Digest as _, Md5};
use serde::Deserialize;
use tempfile::TempDir;

use crate::{
    Run,
    audit::Findings,
    fetched::fetch,
    suite::{self, Call, Served},
    vote::{Stop, samples_apart, served_apart},
};

/// The file that has the MD5 of what `dwebp` writes.
const ANSWERS: &str = "libwebp_tests.md5";

/// The start of the name of each file whose picture the data has itself, and
/// the name of that picture without its extension: `test_lossless.sh` pairs them.
const PICTURES: [(&str, &str); 3] = [
    ("lossless_vec_1_", "grid"),
    ("lossless_vec_2_", "peak"),
    ("lossless_color_transform.", "lossless_color_transform"),
];

/// Where the data is, and what each file of it is.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    /// The repository that holds it.
    repository: String,
    /// The commit of it.
    commit: String,
    /// The SHA-256 of each file that is read, by its name.
    sha256: BTreeMap<String, String>,
}

impl Source {
    /// The one that the file `list` states.
    ///
    /// # Errors
    ///
    /// It cannot be read, or is not of that form.
    fn read(list: &Path) -> Result<Self, String> {
        let failed = |what: String| format!("{}: {what}", list.display());
        let text = fs::read_to_string(list).map_err(|err| failed(err.to_string()))?;
        toml::from_str(&text).map_err(|err| failed(err.to_string()))
    }

    /// Fetch its files into the directory `into`.
    ///
    /// # Errors
    ///
    /// One cannot be fetched or written, or is not what the list says it is.
    fn fetch(&self, run: Run<'_>, into: &Path) -> Result<(), String> {
        for (name, sha256) in &self.sha256 {
            let address = format!("{}/raw/{}/{name}", self.repository, self.commit);
            let file = fetch(run, &address, sha256)?;
            fs::write(into.join(name), file).map_err(|err| format!("{name}: {err}"))?;
        }
        Ok(())
    }
}

/// Hold every file of the data that `list` names to what the project says of it.
///
/// # Errors
///
/// The data cannot be fetched, a file of it is not what the list says it is, or
/// libvips cannot be asked.
#[inline]
pub fn check(run: Run<'_>, list: &Path) -> Result<Findings, String> {
    let scratch = TempDir::new().map_err(|err| err.to_string())?;
    let data = scratch.path();
    Source::read(list)?.fetch(run, data)?;
    let sums = fs::read_to_string(data.join(ANSWERS)).map_err(|err| format!("{ANSWERS}: {err}"))?;
    let answers = sums
        .lines()
        .filter_map(|line| line.split_once("  "))
        .map(|(sum, name)| (name, sum))
        .collect();
    // No sound file is refused, so the list of those that may be is empty.
    suite::check(data, call, |served| judge(run, &answers, served), &[])
}

/// What the project says of the file `name` of its data.
fn call(name: &str) -> Option<Call> {
    (Path::new(name).extension()? == "webp").then_some(Call::Sound)
}

/// How a file that is served differs from what the project's decoder makes of
/// it, by its `answers`, and from what libvips does.
///
/// # Errors
///
/// libvips refuses the file, or cannot be asked.
fn judge(
    run: Run<'_>,
    answers: &BTreeMap<&str, &str>,
    served: Served<'_>,
) -> Result<Option<String>, Stop> {
    let samples =
        stored_samples_of_a_webp(served.bytes).map_err(|err| Stop::Broken(err.to_string()))?;
    let name = served
        .path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let (extension, written) =
        as_dwebp_writes((served.picture.width(), served.picture.height()), &samples);
    let picture = PICTURES.iter().find(|(start, _)| name.starts_with(start));
    let is_the_projects = if let Some((_, whole)) = picture {
        let path = served.path.with_file_name(format!("{whole}.{extension}"));
        fs::read(path).map_err(|err| Stop::Broken(err.to_string()))? == written
    } else if let Some(sum) = answers.get(format!("{name}.{extension}").as_str()) {
        *sum == md5_of(&written)
    } else {
        // The data has no answer for `bryce.webp` and
        // `lossless_big_random_alpha.webp`, so libvips gives one.
        match samples_apart(run, served.path, &samples)? {
            Some(apart) => return Ok(Some(apart)),
            None => true,
        }
    };
    if !is_the_projects {
        return Ok(Some(format!(
            "its samples are not those that dwebp writes as {extension}"
        )));
    }
    served_apart(run, served.path, served.bytes, served.picture)
}

/// The MD5 of `written`, as `md5sum` writes it.
fn md5_of(written: &[u8]) -> String {
    format!("{:032x}", u128::from_be_bytes(Md5::digest(written).into()))
}

/// The file that `dwebp` writes of `samples` of a picture of `width` × `height`
/// pixels, and its extension: a PAM where each pixel has alpha, and a PPM where
/// it has none.
fn as_dwebp_writes((width, height): (u32, u32), samples: &[u8]) -> (&'static str, Vec<u8>) {
    let pixels = u64::from(width).saturating_mul(height.into());
    let has_alpha = u64::try_from(samples.len()) == Ok(pixels.saturating_mul(4));
    let (extension, header) = if has_alpha {
        (
            "pam",
            format!(
                "P7\nWIDTH {width}\nHEIGHT {height}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n"
            ),
        )
    } else {
        ("ppm", format!("P6\n{width} {height}\n255\n"))
    };
    (extension, [header.as_bytes(), samples].concat())
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Output};

    use sha2::Sha256;

    use super::*;
    use crate::{audit::report, failed, line, output, printed, repository};

    /// A lossless WebP of two pixels that says it has no alpha, by libwebp's own
    /// `cwebp`.
    const OPAQUE: &[u8] = b"RIFF&\0\0\0WEBPVP8L\x19\0\0\0/\x01\0\0\0\x0Fp\x01\xFF\xCDW\x90\xB6\x01\x8B\xBA;\xFFA~\xA8@D\xFF\x03\0";

    /// What `dwebp` writes of it.
    const PPM: &[u8] = b"P6\n2 1\n255\n\x01\x02\x03\xFA\0\x09";

    /// The same of one that says it has alpha.
    const CLEAR: &[u8] = b"RIFF&\0\0\0WEBPVP8L\x1A\0\0\0/\x01\0\0\x10\x0Fp\x01\xFF\xCDW\x90\xB6\x01\x8B\xBA\xFB\xC0\xFF ?T \xA2\xFF\x01";

    /// What `dwebp` writes of that.
    const PAM: &[u8] = b"P7\nWIDTH 2\nHEIGHT 1\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n\
        \x01\x02\x03\xFF\xFA\0\x09\x80";

    /// The SHA-256 of `content`, in lowercase hexadecimal.
    fn sha256(content: &[u8]) -> String {
        Sha256::digest(content)
            .iter()
            .fold(String::new(), |hex, byte| format!("{hex}{byte:02x}"))
    }

    /// Whether data of these `files` passes, whose list has the hash of each that
    /// `hash` gives, and `tool` runs libvips, and the lines of what is said and of what is at fault.
    fn held(
        files: &[(&str, &[u8])],
        hash: impl Fn(&[u8]) -> String,
        tool: Run<'_>,
    ) -> (bool, String, String) {
        let scratch = TempDir::new().expect("a scratch directory");
        let list = scratch.path().join("suite.toml");
        let hashes: Vec<_> = files
            .iter()
            .map(|(name, content)| format!("{name:?} = {:?}\n", hash(content)))
            .collect();
        let stated = format!(
            "repository = \"https://example.org/data\"\ncommit = \"c0\"\n[sha256]\n{}",
            hashes.concat()
        );
        fs::write(&list, stated).expect("the list is written");
        // curl's answers are the files, and any other program is asked.
        let run = |command: &mut Command| {
            if command.get_program() != "curl" {
                return tool(command);
            }
            let asked = line(command);
            let (_, name) = asked
                .split_once(" https://example.org/data/raw/c0/")
                .expect("a file of the commit");
            let (_, content) = files
                .iter()
                .find(|(known, _)| *known == name)
                .expect("one that is listed");
            Ok(Output {
                stdout: content.to_vec(),
                ..printed("")
            })
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let passed =
            report(check(&run, &list), &mut out, &mut err, None).expect("the report is written");
        let text = |written| String::from_utf8(written).expect("text");
        (passed, text(out), text(err))
    }

    /// The MD5 of what `dwebp` writes of `name`, as the data has it.
    fn answer(name: &str, written: &[u8]) -> String {
        format!("{}  {name}\n", md5_of(written))
    }

    #[test]
    fn each_file_is_held_to_the_answer_there_is_for_it() {
        let answers = [
            answer("clear.webp.pam", PAM),
            answer("clear.webp.ppm", b"not asked"),
            answer("opaque.webp.pam", b"not asked"),
            answer("opaque.webp.ppm", PPM),
        ];
        let (passed, said, faults) = held(
            &[
                (ANSWERS, answers.concat().as_bytes()),
                ("clear.webp", CLEAR),
                ("opaque.webp", OPAQUE),
                ("lossless_vec_1_0.webp", CLEAR),
                ("grid.pam", PAM),
                ("lossless_vec_2_0.webp", OPAQUE),
                ("peak.ppm", PPM),
                ("unanswered.webp", CLEAR),
            ],
            sha256,
            &output,
        );
        assert_eq!((passed, faults.as_str()), (true, ""));
        assert!(
            said.contains("5 sound served as judged, 0 broken refused"),
            "{said}"
        );
    }

    #[test]
    fn a_file_whose_samples_are_not_dwebps_is_at_fault_by_name() {
        let (passed, _, faults) = held(
            &[
                (ANSWERS, answer("summed.webp.ppm", PAM).as_bytes()),
                ("summed.webp", OPAQUE),
                ("lossless_vec_1_0.webp", CLEAR),
                ("grid.pam", PPM),
            ],
            sha256,
            &output,
        );
        assert!(!passed);
        assert_eq!(
            faults,
            "lossless_vec_1_0.webp: its samples are not those that dwebp writes as pam\n\
             summed.webp: its samples are not those that dwebp writes as ppm\n"
        );
    }

    #[test]
    fn a_file_that_libvips_refuses_is_at_fault_by_name() {
        let answer = answer("answered.webp.ppm", PPM);
        let files = [
            (ANSWERS, answer.as_bytes()),
            ("answered.webp", OPAQUE),
            ("unanswered.webp", OPAQUE),
        ];
        let (passed, _, faults) = held(&files, sha256, &|_| Ok(failed("not a picture")));
        assert!(!passed);
        for name in ["answered.webp", "unanswered.webp"] {
            assert!(
                faults.contains(&format!("{name}: it is served, and its judge refuses it: ")),
                "{faults}"
            );
        }
    }

    #[test]
    fn a_file_that_is_not_what_the_list_says_is_not_read() {
        let (passed, said, faults) = held(&[("a.webp", OPAQUE)], |_| "0".to_owned(), &output);
        assert_eq!((passed, said.as_str()), (false, ""));
        assert!(
            faults.starts_with("https://example.org/data/raw/c0/a.webp: its SHA-256 is "),
            "{faults}"
        );
    }

    #[test]
    fn data_without_the_answers_is_an_error_that_names_them() {
        let (passed, _, faults) = held(&[("a.webp", OPAQUE)], sha256, &output);
        assert!(!passed);
        assert!(faults.starts_with("libwebp_tests.md5: "), "{faults}");
    }

    /// Of every file the data has, the list names each that the audit reads.
    #[test]
    fn the_tracked_list_names_131_pictures_and_their_answers() {
        let source = Source::read(&repository("tests/suites/webp/suite.toml")).expect("it is one");
        let names = || source.sha256.keys();
        assert_eq!(names().filter(|name| call(name).is_some()).count(), 131);
        assert_eq!(names().count(), 135);
    }

    #[test]
    fn a_list_that_cannot_be_read_is_named() {
        let absent = Path::new("absent.toml");
        let failure = Source::read(absent).expect_err("it is not there");
        assert!(failure.starts_with("absent.toml: "), "{failure}");
    }
}
