// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The official IIIF validator, from the locked project in
//! `tools/iiif-validator`.

use core::net::SocketAddr;
use std::process::Command;

use crate::{Run, repository, value};

/// The master both suites ask for: the validator's own reference image.
/// `tests/fixtures/PROVENANCE.md` says how it was made.
const REFERENCE: &str = "iiif_validator_reference.tif";

/// The level both suites run at: the validator's highest, so every test
/// it has for a version runs, the optional features' included.
const LEVEL: &str = "3";

/// One version of the Image API, and where the server serves it.
struct Suite {
    /// The version, as the validator names it: `2.0` is every 2.x.
    version: &'static str,
    /// The path the version's requests start with.
    prefix: &'static str,
}

/// Every version the server claims.
const SUITES: [Suite; 2] = [
    Suite {
        version: "3.0",
        prefix: "iiif/3",
    },
    Suite {
        version: "2.0",
        prefix: "iiif/2",
    },
];

/// A validator test that fails because the test itself is wrong.
struct Broken {
    /// The test, by the validator's own name.
    test: &'static str,
    /// The versions whose suite it fails in.
    versions: &'static [&'static str],
    /// What is wrong with it.
    reason: &'static str,
}

/// Every validator test expected to fail.
///
/// The match is exact, so the validator commit that repairs one turns
/// the run red until its entry is deleted. iiif-server#351 holds the
/// list and how each entry leaves.
const BROKEN: [Broken; 4] = [
    Broken {
        test: "format_jp2",
        versions: &["3.0", "2.0"],
        reason: "it uses `magic.Magic()` as a context manager, which python-magic does not provide",
    },
    Broken {
        test: "format_pdf",
        versions: &["3.0", "2.0"],
        reason: "it uses `magic.Magic()` as a context manager, which python-magic does not provide",
    },
    Broken {
        test: "format_webp",
        versions: &["3.0", "2.0"],
        reason: "it compares bytes with a string, which are never equal",
    },
    Broken {
        test: "size_up",
        versions: &["3.0"],
        reason: "it expects `^max` at the image's own size, where the specification scales it to the server's limits",
    },
];

/// What one suite found.
#[derive(Debug)]
#[non_exhaustive]
pub struct Report {
    /// The Image API version the suite checks, as the validator names it.
    pub version: &'static str,
    /// Each validator test that did not do what was expected of it, in
    /// words that name it. Empty when the suite passes.
    pub departures: Vec<String>,
    /// Everything the validator said.
    pub log: String,
}

/// The statements that become the validator's entry script, with the
/// arguments left to it.
///
/// `python` runs them, and the script is not started by its name: uv
/// writes it a `#!/bin/sh` first line when the environment's path is
/// long, and macOS strips `DYLD_*` there (measured 2026-12-22).
const ENTER: &str = "\
import runpy, shutil
runpy.run_path(shutil.which('iiif-validate.py'), run_name='__main__')
";

/// The statements a seeded run puts before [`ENTER`]: seed the draws the
/// validator makes from the first argument, and take it away.
///
/// The validator has no option for a seed. The statements are here and
/// not in a Python file because a file would make Python a second
/// language this repository ships, with a test suite, a coverage floor
/// and a mutation run of its own, for a few statements.
const SEEDED: &str = "\
import random, sys
random.seed(int(sys.argv.pop(1)))
";

/// Run every suite against `server`. With a `seed` the validator draws
/// the same sizes, regions and rotations on every run.
///
/// # Errors
///
/// A suite does not run to its end. A test that fails is no error: its
/// suite's [`Report`] says whether that was expected.
#[inline]
pub fn run(run: Run<'_>, server: SocketAddr, seed: Option<u32>) -> Result<Vec<Report>, String> {
    let libmagic = value(run, Command::new("mise").args(["where", "conda:libmagic"]))?;
    SUITES
        .into_iter()
        .map(|suite| {
            let arguments = arguments(&suite, server, seed, &libmagic);
            let ran = run(Command::new("uv")
                .args(arguments)
                .current_dir(repository("")))?;
            let log = String::from_utf8_lossy(&ran.stderr).into_owned();
            Ok(Report {
                version: suite.version,
                departures: departures(suite.version, &failed_tests(&log)?),
                log,
            })
        })
        .collect()
}

/// The arguments that make `uv` run one suite, from the root of the
/// repository.
///
/// The library path is set by `env`, inside `uv run`, and not on `uv`:
/// macOS strips `DYLD_*` from the environment of a program signed with
/// the hardened runtime, and `uv` is one.
fn arguments(suite: &Suite, server: SocketAddr, seed: Option<u32>, libmagic: &str) -> Vec<String> {
    let mut arguments = vec![
        "run".to_owned(),
        "--locked".to_owned(),
        "--project".to_owned(),
        "tools/iiif-validator".to_owned(),
        "env".to_owned(),
        format!("DYLD_LIBRARY_PATH={libmagic}/lib"),
        format!("LD_LIBRARY_PATH={libmagic}/lib"),
        "python".to_owned(),
        "-c".to_owned(),
    ];
    arguments.extend(entry(seed));
    arguments.extend([
        "--server".to_owned(),
        server.to_string(),
        "--prefix".to_owned(),
        suite.prefix.to_owned(),
        "--identifier".to_owned(),
        REFERENCE.to_owned(),
        "--version".to_owned(),
        suite.version.to_owned(),
        "--level".to_owned(),
        LEVEL.to_owned(),
        "--verbose".to_owned(),
    ]);
    arguments
}

/// What follows `python -c`: the statements, and the seed they take.
fn entry(seed: Option<u32>) -> Vec<String> {
    seed.map_or_else(
        || vec![ENTER.to_owned()],
        |number| vec![format!("{SEEDED}{ENTER}"), number.to_string()],
    )
}

/// Compare the tests that failed in the suite of `version` with those
/// [`BROKEN`] expects to: one line for each test in one set only.
fn departures(version: &str, failed: &[String]) -> Vec<String> {
    let expected = || {
        BROKEN
            .iter()
            .filter(|broken| broken.versions.contains(&version))
    };
    let unexpected = failed
        .iter()
        .filter(|test| expected().all(|broken| broken.test != test.as_str()))
        .map(|test| format!("{test} failed"));
    let repaired = expected()
        .filter(|broken| failed.iter().all(|test| test != broken.test))
        .map(|broken| {
            format!(
                "{} did not fail: delete its entry from the expected failures (it was there because {})",
                broken.test, broken.reason
            )
        });
    unexpected.chain(repaired).collect()
}

/// Read which tests a suite's log says failed.
///
/// # Errors
///
/// The log does not end in a summary that agrees with it: the validator
/// stopped early, ran nothing, or failed in a form this does not read.
/// The message is the log.
fn failed_tests(log: &str) -> Result<Vec<String>, String> {
    let failed: Vec<String> = log.lines().filter_map(failed_test).collect();
    match log.lines().rev().find_map(summary) {
        Some((tests, failures)) if tests > 0 && failures == failed.len() => Ok(failed),
        _ => Err(format!("the validator did not finish:\n{log}")),
    }
}

/// The name in a line like `[2] test cors FAIL`.
fn failed_test(line: &str) -> Option<String> {
    let (_, test) = line.strip_prefix('[')?.split_once("] test ")?;
    test.strip_suffix(" FAIL").map(str::to_owned)
}

/// The counts in a line like `Done (33 tests, 0 failures)`: the tests
/// run, then those that failed.
fn summary(line: &str) -> Option<(usize, usize)> {
    let counts = line.strip_prefix("Done (")?.strip_suffix(" failures)")?;
    let (tests, failures) = counts.split_once(" tests, ")?;
    Some((tests.parse().ok()?, failures.parse().ok()?))
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::missing_panics_doc,
        reason = "a test's panic is its failure signal"
    )]

    use core::net::{IpAddr, Ipv4Addr};

    use super::*;
    use crate::{failed, line, printed};

    /// Lines of the 3.0 suite's log against a server that sends no CORS
    /// header, recorded 2026-12-22. The summary counts these lines.
    const ONE_FAILURE: &str = "\
[1] test baseurl_redirect PASS
  url: []
  tests: ['redirect']

[2] test cors FAIL
  url: ['http://127.0.0.1:6473/iiif/3/iiif_validator_reference.tif/info.json']
  got: \n  expected: *
  type: CORS
  message: Failed to get correct CORS header.
  Is Warning?: False
Done (2 tests, 1 failures)
";

    /// The address the argument tests ask for.
    const SERVER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 6464);

    #[test]
    fn a_failed_test_is_named() {
        let failed = failed_tests(ONE_FAILURE).expect("the log ends in its summary");
        assert_eq!(failed, ["cors"]);
    }

    #[test]
    fn a_clean_log_names_nothing() {
        let failed = failed_tests("[1] test cors PASS\nDone (1 tests, 0 failures)\n")
            .expect("the log ends in its summary");
        assert!(failed.is_empty(), "{failed:?}");
    }

    #[test]
    fn a_validator_that_stops_early_is_not_a_clean_run() {
        let failure =
            failed_tests("ImportError: failed to find libmagic.  Check your installation")
                .expect_err("there is no summary");
        assert_eq!(
            failure,
            "the validator did not finish:\n\
             ImportError: failed to find libmagic.  Check your installation"
        );
    }

    #[test]
    fn a_run_of_no_tests_is_not_a_clean_run() {
        failed_tests("Done (0 tests, 0 failures)\n").expect_err("nothing was tested");
    }

    #[test]
    fn a_summary_that_disagrees_with_its_log_is_refused() {
        failed_tests("[1] test cors PASS\nDone (1 tests, 1 failures)\n")
            .expect_err("the log names no failed test");
    }

    /// The result lines of the 3.0 suite's failures against this server,
    /// recorded 2026-12-22, with its summary.
    const EXPECTED: &str = "\
[5] test format_jp2 FAIL
[7] test format_pdf FAIL
[10] test format_webp FAIL
[43] test size_up FAIL
Done (45 tests, 4 failures)
";

    /// The same suite against the published 0.3.3, which refused a
    /// confining box larger than the region.
    const ONE_MORE: &str = "\
[5] test format_jp2 FAIL
[7] test format_pdf FAIL
[10] test format_webp FAIL
[40] test size_noup FAIL
[43] test size_up FAIL
Done (45 tests, 5 failures)
";

    /// The 2.x suite's, where `size_up` passes.
    const VERSION_2: &str = "\
[5] test format_jp2 FAIL
[7] test format_pdf FAIL
[10] test format_webp FAIL
Done (42 tests, 3 failures)
";

    /// What the suite of `version` departs in, by its `log`.
    fn judged(version: &str, log: &str) -> Vec<String> {
        departures(
            version,
            &failed_tests(log).expect("the log ends in its summary"),
        )
    }

    #[test]
    fn the_expected_failures_alone_are_a_pass() {
        assert_eq!(judged("3.0", EXPECTED), Vec::<String>::new());
        assert_eq!(judged("2.0", VERSION_2), Vec::<String>::new());
    }

    #[test]
    fn a_failure_outside_the_expectation_is_named() {
        assert_eq!(judged("3.0", ONE_MORE), ["size_noup failed"]);
        assert_eq!(judged("2.0", EXPECTED), ["size_up failed"]);
    }

    #[test]
    fn an_expected_failure_that_passed_is_an_entry_to_delete() {
        assert_eq!(
            judged("3.0", VERSION_2),
            [
                "size_up did not fail: delete its entry from the expected failures (it was there \
                 because it expects `^max` at the image's own size, where the specification \
                 scales it to the server's limits)"
            ]
        );
    }

    /// The 3.0 suite fails one test more than expected, and the 2.x suite
    /// only those that are.
    #[test]
    fn every_version_is_run_and_reported() {
        let reports = run(
            &|command| {
                let asked = line(command);
                Ok(if asked == "mise where conda:libmagic" {
                    printed("/magic\n")
                } else if asked.contains("LD_LIBRARY_PATH=/magic/lib") && asked.contains("iiif/3") {
                    failed(ONE_MORE)
                } else {
                    failed(VERSION_2)
                })
            },
            SERVER,
            None,
        )
        .expect("both suites end in their summary");
        let found: Vec<_> = reports
            .iter()
            .map(|report| {
                (
                    report.version,
                    report.departures.join("; "),
                    report.log.as_str(),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                ("3.0", "size_noup failed".to_owned(), ONE_MORE),
                ("2.0", String::new(), VERSION_2),
            ]
        );
    }

    /// What every run of the 3.0 suite starts with, up to the statements.
    const START: [&str; 9] = [
        "run",
        "--locked",
        "--project",
        "tools/iiif-validator",
        "env",
        "DYLD_LIBRARY_PATH=/magic/lib",
        "LD_LIBRARY_PATH=/magic/lib",
        "python",
        "-c",
    ];

    /// What every run of the 3.0 suite hands the validator.
    const OPTIONS: [&str; 11] = [
        "--server",
        "127.0.0.1:6464",
        "--prefix",
        "iiif/3",
        "--identifier",
        "iiif_validator_reference.tif",
        "--version",
        "3.0",
        "--level",
        "3",
        "--verbose",
    ];

    #[test]
    fn a_seeded_run_seeds_and_then_enters_the_validator() {
        let [suite, _] = SUITES;
        let statements = "\
import random, sys
random.seed(int(sys.argv.pop(1)))
import runpy, shutil
runpy.run_path(shutil.which('iiif-validate.py'), run_name='__main__')
";
        assert_eq!(
            arguments(&suite, SERVER, Some(7), "/magic"),
            [&START[..], &[statements, "7"], &OPTIONS[..]].concat()
        );
    }

    #[test]
    fn an_unseeded_run_enters_the_validator_alone() {
        let [suite, _] = SUITES;
        let statements = "\
import runpy, shutil
runpy.run_path(shutil.which('iiif-validate.py'), run_name='__main__')
";
        assert_eq!(
            arguments(&suite, SERVER, None, "/magic"),
            [&START[..], &[statements], &OPTIONS[..]].concat()
        );
    }
}
