// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Whether an image request became much slower than in the last release.
//!
//! The release and this tree are each built by the compiler they pin, on
//! the same machine, and serve the same masters side by side. A figure
//! alone says nothing about a machine nobody knows; the ratio of two taken
//! in one run does. A slowdown from this repository's code, from a
//! dependency or from a compiler is then on one side only.

use core::{
    fmt::{self, Display, Formatter},
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use std::{
    fs::{self, File},
    io::{self, Write},
    net::TcpListener,
    path::Path,
    process::{Child, Command},
};

use toml::Table;

use crate::{Run, health, repository, value};

/// A JPEG-in-TIFF pyramid, 2048×1536.
const TIFF: &str = "jpeg_tiff_ycbcr420.tif";

/// A lossless tiled JPEG 2000 master, 8192×8192.
const JP2: &str = "jp2_lossless.jp2";

/// The requests timed, in the order of their rows: here, and by
/// `mise run bench`.
pub const CASES: [Case; 5] = [
    Case {
        label: "TIFF tile, native",
        master: TIFF,
        request: "512,512,512,512/max/0/default.jpg",
    },
    Case {
        label: "TIFF full to 512",
        master: TIFF,
        request: "full/512,/0/default.jpg",
    },
    Case {
        label: "JP2 region, native",
        master: JP2,
        request: "3072,2560,512,512/max/0/default.jpg",
    },
    Case {
        label: "JP2 region, reduced",
        master: JP2,
        request: "2048,2048,2048,2048/512,/0/default.jpg",
    },
    Case {
        label: "rotation, sampled",
        master: TIFF,
        request: "full/max/33/default.png",
    },
];

/// How many requests a time is the fastest of. Only the fastest repeats
/// from run to run on a busy machine.
const SAMPLES: usize = 15;

/// One request on one master.
#[derive(Debug)]
#[non_exhaustive]
pub struct Case {
    /// The name of its row.
    pub label: &'static str,
    /// A file of `tests/fixtures`.
    pub master: &'static str,
    /// The path of the request, after the identifier.
    pub request: &'static str,
}

impl Display for Case {
    #[inline]
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.label)
    }
}

/// How long one case takes in the last release and in this tree.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Timing {
    /// The label of the case.
    pub case: &'static str,
    /// The fastest request to the release's server.
    pub release: Duration,
    /// The fastest request to this tree's server.
    pub tree: Duration,
}

impl Timing {
    /// The finding of a case that collapsed: it takes more than twice as
    /// long as in the release.
    #[must_use]
    #[inline]
    pub fn collapse(&self) -> Option<String> {
        (self.tree > self.release.saturating_mul(2)).then(|| {
            format!(
                "{} is more than twice as slow as in the last release",
                self.case
            )
        })
    }
}

impl Display for Timing {
    #[inline]
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let millisecond = Duration::from_millis(1);
        write!(
            f,
            "{}: {:.1} ms in the last release, {:.1} ms in this tree, ratio {:.2}",
            self.case,
            self.release.div_duration_f64(millisecond),
            self.tree.div_duration_f64(millisecond),
            self.tree.div_duration_f64(self.release)
        )
    }
}

/// A running server, stopped when it is dropped.
#[derive(Debug)]
pub struct Server(Child);

impl Drop for Server {
    #[inline]
    fn drop(&mut self) {
        // Either fails only for a server that has already ended.
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

/// What starts a server and leaves it running until the value returned is
/// dropped: [`start`], or a test's record of it.
pub type Start<'start, S> = &'start dyn Fn(&mut Command) -> Result<S, String>;

/// Start `command` and leave it running.
///
/// # Errors
///
/// The program cannot be started.
#[inline]
pub fn start(command: &mut Command) -> Result<Server, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    command
        .spawn()
        .map(Server)
        .map_err(|err| format!("{program}: {err}"))
}

/// Build the release `version` in `scratch`, an empty directory, and this
/// tree, and time every one of [`CASES`] on both.
///
/// # Errors
///
/// The release has no tag, either server cannot be built, started or
/// reached, or a request is not answered with an image.
#[inline]
pub fn compare<S>(
    run: Run<'_>,
    start: Start<'_, S>,
    version: &str,
    scratch: &Path,
) -> Result<Vec<Timing>, String> {
    export(run, version, scratch)?;
    let exported = scratch.join("release");
    let manifest = exported.join("mise.toml");
    let pins =
        fs::read_to_string(&manifest).map_err(|err| format!("{}: {err}", manifest.display()))?;
    for mut command in release_build(&rust(&pins)?, &exported) {
        value(run, &mut command)?;
    }
    value(
        run,
        Command::new("cargo").args(["build", "--release", "--locked", "-p", "iiif-server"]),
    )?;
    let built = Path::new("target/release/iiif-server");
    let (release, _release_server) = serve(run, start, &exported.join(built), health::LIMIT)?;
    let (tree, _tree_server) = serve(run, start, &repository("").join(built), health::LIMIT)?;
    CASES
        .iter()
        .map(|case| {
            Ok(Timing {
                case: case.label,
                release: fastest(run, release, case)?,
                tree: fastest(run, tree, case)?,
            })
        })
        .collect()
}

/// Print a line for each of `timings` to `out`, and add it to the file
/// `summary`, where there is one.
///
/// # Errors
///
/// Either cannot be written.
#[inline]
pub fn report(timings: &[Timing], out: &mut dyn Write, summary: Option<&Path>) -> io::Result<()> {
    for timing in timings {
        writeln!(out, "{timing}")?;
    }
    if let Some(path) = summary {
        let mut file = File::options().append(true).create(true).open(path)?;
        for timing in timings {
            writeln!(file, "- {timing}")?;
        }
    }
    Ok(())
}

/// Fetch the tag of the release `version`, and unpack its tree into the
/// directory `release` of `scratch`.
///
/// # Errors
///
/// There is no such tag, or its tree cannot be unpacked.
fn export(run: Run<'_>, version: &str, scratch: &Path) -> Result<(), String> {
    let tag = format!("v{version}");
    let archive = scratch.join("release.tar");
    value(
        run,
        Command::new("git").args(["fetch", "--no-tags", "origin", "tag", &tag]),
    )
    .map_err(|failure| format!("the last release, {tag}, cannot be fetched: {failure}"))?;
    value(
        run,
        Command::new("git")
            .args(["archive", "--prefix=release/", "--output"])
            .arg(&archive)
            .arg(&tag),
    )?;
    value(
        run,
        Command::new("tar")
            .arg("-xf")
            .arg(&archive)
            .arg("-C")
            .arg(scratch),
    )?;
    Ok(())
}

/// The Rust that the `mise.toml` in `pins` builds with: the first one it
/// lists, which is the one mise puts on the path.
///
/// # Errors
///
/// It is not TOML, or it names no Rust version there.
fn rust(pins: &str) -> Result<String, String> {
    let document: Table = pins
        .parse()
        .map_err(|err| format!("the release's mise.toml is not TOML: {err}"))?;
    let pinned = document
        .get("tools")
        .and_then(|tools| tools.get("rust"))
        .ok_or("the release's mise.toml has no tools.rust")?;
    let first = pinned
        .as_array()
        .map_or(Some(pinned), |entries| entries.first())
        .ok_or("tools.rust of the release's mise.toml is empty")?;
    first
        .get("version")
        .unwrap_or(first)
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| {
            "the first entry of tools.rust of the release's mise.toml names no version".to_owned()
        })
}

/// The commands that install Rust `version` and build the server of the
/// tree `exported` with it.
///
/// By `rustup`, not `mise x`: under `MISE_LOCKED`, which the audit's job
/// sets, mise builds with this tree's Rust where its lock does not hold
/// the version, and ends well.
fn release_build(version: &str, exported: &Path) -> [Command; 2] {
    let mut install = Command::new("rustup");
    install.args(["toolchain", "install", version]).args([
        "--profile",
        "minimal",
        "--no-self-update",
    ]);
    let mut build = Command::new("rustup");
    build
        .args(["run", version, "cargo", "build", "--release", "--locked"])
        .args(["-p", "iiif-server", "--manifest-path"])
        .arg(exported.join("Cargo.toml"));
    [install, build]
}

/// Start the server `binary` on this tree's fixtures and a free local
/// port, and wait up to `limit` until it is healthy by its own word.
///
/// # Errors
///
/// No port is free, or the server does not start or become healthy.
fn serve<S>(
    run: Run<'_>,
    start: Start<'_, S>,
    binary: &Path,
    limit: Duration,
) -> Result<(SocketAddr, S), String> {
    let address = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|listener| listener.local_addr())
        .map_err(|err| format!("a free port: {err}"))?;
    let server = start(
        Command::new(binary)
            .arg("serve")
            .arg(repository("tests/fixtures"))
            .args(["--bind", &address.to_string()]),
    )?;
    let mut probe = Command::new(binary);
    probe.args(["healthcheck", &address.to_string()]);
    health::wait(run, &mut probe, limit)
        .map_err(|failure| format!("{}: {failure}", binary.display()))?;
    Ok((address, server))
}

/// The fastest of [`SAMPLES`] requests for `case` to `server`, after one
/// that is not counted.
///
/// # Errors
///
/// As [`time`], for any of them.
fn fastest(run: Run<'_>, server: SocketAddr, case: &Case) -> Result<Duration, String> {
    time(run, server, case)?;
    (0..SAMPLES).try_fold(Duration::MAX, |fastest, _| {
        time(run, server, case).map(|taken| fastest.min(taken))
    })
}

/// How long `server` takes to answer the request of `case`.
///
/// # Errors
///
/// There is no answer, its status is not 200, or `curl` prints no time.
fn time(run: Run<'_>, server: SocketAddr, case: &Case) -> Result<Duration, String> {
    let url = format!("http://{server}/iiif/3/{}/{}", case.master, case.request);
    let answer = value(
        run,
        Command::new("curl")
            .args(["--silent", "--show-error", "--output", "/dev/null"])
            .args(["--write-out", "%{http_code} %{time_total}"])
            .arg(&url),
    )
    .map_err(|failure| format!("{case}: {url}: {failure}"))?;
    answer
        .strip_prefix("200 ")
        .and_then(|seconds| seconds.parse().ok())
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .ok_or_else(|| format!("{case}: {url}: {answer}, expected 200 and a time"))
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::missing_panics_doc,
        reason = "a test's panic is its failure signal"
    )]

    use core::cell::{Cell, RefCell};
    use std::process::Output;

    use tempfile::TempDir;

    use super::*;
    use crate::{failed, line, output, printed};

    /// The pins of the release 0.3.3, without their options.
    const PINS: &str = r#"
        [tools]
        rust = [
          { version = "1.97.1", components = "clippy" },
          { version = "nightly-2026-07-20" },
          { version = "1.96.0" },
        ]
    "#;

    /// A server that only records its start and its stop.
    struct Recorded<'log> {
        log: &'log RefCell<Vec<String>>,
        binary: String,
    }

    impl Drop for Recorded<'_> {
        fn drop(&mut self) {
            self.log.borrow_mut().push(format!("stop {}", self.binary));
        }
    }

    /// Compare with the release 0.3.3, unpacked in `scratch`,
    /// where every command that holds `changed` answers `answer` and the
    /// others do as they should: what became of it, and what was run.
    fn compared(
        scratch: &Path,
        changed: &str,
        answer: &Output,
    ) -> (Result<Vec<Timing>, String>, Vec<String>) {
        let log = RefCell::new(Vec::new());
        let done = compare(
            &|command| {
                let asked = line(command);
                let answered = if asked.contains(changed) {
                    answer.clone()
                } else if asked.starts_with("tar ") {
                    fs::create_dir_all(scratch.join("release")).map_err(|err| err.to_string())?;
                    fs::write(scratch.join("release/mise.toml"), PINS)
                        .map_err(|err| err.to_string())?;
                    printed("")
                } else if asked.starts_with("curl ") {
                    printed("200 0.004000")
                } else {
                    printed("")
                };
                log.borrow_mut().push(asked);
                Ok(answered)
            },
            &|command| {
                log.borrow_mut().push(line(command));
                Ok(Recorded {
                    log: &log,
                    binary: command.get_program().to_string_lossy().into_owned(),
                })
            },
            "0.3.3",
            scratch,
        );
        (done, log.into_inner())
    }

    /// Why the comparison ends where every command that holds `changed`
    /// answers `answer`, and what was run.
    fn refusal(changed: &str, answer: &Output) -> (String, Vec<String>) {
        let scratch = TempDir::new().expect("a scratch directory");
        let (done, ran) = compared(scratch.path(), changed, answer);
        (done.expect_err("the changed answer is refused"), ran)
    }

    /// The first case, taking `release` and `tree` microseconds.
    fn timing(release: u64, tree: u64) -> Timing {
        Timing {
            case: "TIFF tile, native",
            release: Duration::from_micros(release),
            tree: Duration::from_micros(tree),
        }
    }

    /// The address a started server was told to bind.
    fn bound(started: &str) -> &str {
        started
            .rsplit_once(" --bind ")
            .expect("a server is told its address")
            .1
    }

    #[test]
    fn a_case_more_than_twice_as_slow_is_red() {
        assert_eq!(
            timing(100, 201).collapse(),
            Some("TIFF tile, native is more than twice as slow as in the last release".to_owned())
        );
        assert_eq!(timing(100, 200).collapse(), None);
    }

    #[test]
    fn a_request_that_fails_is_an_error_not_a_time() {
        for (answer, said) in [
            (
                printed("503 0.000300"),
                "503 0.000300, expected 200 and a time",
            ),
            (printed("200 soon"), "200 soon, expected 200 and a time"),
            (printed("200 -1"), "200 -1, expected 200 and a time"),
            (
                failed("curl: (7) refused"),
                "curl ended with exit status: 1: curl: (7) refused",
            ),
        ] {
            let (failure, ran) = refusal("full/512,/0/default.jpg", &answer);
            let release = ran
                .iter()
                .find(|asked| asked.contains(" serve "))
                .expect("the release's server is started");
            assert_eq!(
                failure,
                format!(
                    "TIFF full to 512: http://{}/iiif/3/jpeg_tiff_ycbcr420.tif/full/512,/0/default.jpg: \
                     {said}",
                    bound(release)
                )
            );
        }
    }

    #[test]
    fn the_first_request_is_not_counted_and_the_fastest_is_the_time() {
        let asked = Cell::new(0_u32);
        let fastest = fastest(
            &|_| {
                asked.set(asked.get() + 1);
                Ok(printed(match asked.get() {
                    1 => "200 0.001",
                    16 => "200 0.002",
                    _ => "200 0.003",
                }))
            },
            SocketAddr::from(([127, 0, 0, 1], 6363)),
            &CASES[0],
        );
        assert_eq!(fastest, Ok(Duration::from_millis(2)));
        assert_eq!(asked.get(), 16);
    }

    #[test]
    fn the_release_is_built_by_the_compiler_it_pinned() {
        for (pins, version) in [
            (PINS, "1.97.1"),
            ("[tools]\nrust = \"1.99.1\"", "1.99.1"),
            ("[tools]\nrust = [\"1.98.0\", \"1.96.0\"]", "1.98.0"),
            ("[tools]\nrust = { version = \"1.99.0\" }", "1.99.0"),
        ] {
            let pinned = rust(pins).expect("a Rust is pinned");
            assert_eq!(
                release_build(&pinned, Path::new("/release")).map(|command| line(&command)),
                [
                    format!(
                        "rustup toolchain install {version} --profile minimal --no-self-update"
                    ),
                    format!(
                        "rustup run {version} cargo build --release --locked -p iiif-server \
                         --manifest-path /release/Cargo.toml"
                    ),
                ]
            );
        }
    }

    #[test]
    fn a_release_that_pins_no_rust_is_refused() {
        for (pins, said) in [
            ("", "the release's mise.toml has no tools.rust"),
            (
                "[tools]\nnode = \"24\"",
                "the release's mise.toml has no tools.rust",
            ),
            (
                "[tools]\nrust = []",
                "tools.rust of the release's mise.toml is empty",
            ),
            (
                "[tools]\nrust = 1",
                "the first entry of tools.rust of the release's mise.toml names no version",
            ),
            (
                "[tools]\nrust = [{ profile = \"minimal\" }, \"1.96.0\"]",
                "the first entry of tools.rust of the release's mise.toml names no version",
            ),
        ] {
            assert_eq!(rust(pins), Err(said.to_owned()));
        }
    }

    #[test]
    fn pins_that_are_not_toml_are_refused() {
        let failure = rust("[tools").expect_err("the table is not closed");
        assert!(
            failure.starts_with("the release's mise.toml is not TOML: "),
            "{failure}"
        );
    }

    #[test]
    fn a_version_without_its_tag_is_refused() {
        let (failure, ran) = refusal(
            "git fetch",
            &failed("fatal: couldn't find remote ref refs/tags/v0.3.3"),
        );
        assert_eq!(
            failure,
            "the last release, v0.3.3, cannot be fetched: git ended with exit status: 1: fatal: \
             couldn't find remote ref refs/tags/v0.3.3"
        );
        assert_eq!(ran, ["git fetch --no-tags origin tag v0.3.3"]);
    }

    #[test]
    fn a_release_without_its_pins_is_refused() {
        let scratch = TempDir::new().expect("a scratch directory");
        let (done, _) = compared(scratch.path(), "tar ", &printed(""));
        assert_eq!(
            done,
            Err(format!(
                "{}: No such file or directory (os error 2)",
                scratch.path().join("release/mise.toml").display()
            ))
        );
    }

    #[test]
    fn every_command_is_run_in_order_and_both_servers_stopped() {
        let scratch = TempDir::new().expect("a scratch directory");
        let (done, ran) = compared(scratch.path(), "no command", &printed(""));
        assert_eq!(
            done,
            Ok(CASES
                .iter()
                .map(|case| Timing {
                    case: case.label,
                    release: Duration::from_millis(4),
                    tree: Duration::from_millis(4),
                })
                .collect())
        );

        let at = scratch.path().display();
        let fixtures = repository("tests/fixtures");
        let release = format!("{at}/release/target/release/iiif-server");
        let tree = repository("target/release/iiif-server")
            .display()
            .to_string();
        let addresses: Vec<_> = ran
            .iter()
            .filter(|asked| asked.contains(" serve "))
            .map(|started| bound(started))
            .collect();
        assert_eq!(addresses.len(), 2);
        let mut expected = vec![
            "git fetch --no-tags origin tag v0.3.3".to_owned(),
            format!("git archive --prefix=release/ --output {at}/release.tar v0.3.3"),
            format!("tar -xf {at}/release.tar -C {at}"),
            "rustup toolchain install 1.97.1 --profile minimal --no-self-update".to_owned(),
            format!(
                "rustup run 1.97.1 cargo build --release --locked -p iiif-server \
                 --manifest-path {at}/release/Cargo.toml"
            ),
            "cargo build --release --locked -p iiif-server".to_owned(),
        ];
        for (binary, address) in [&release, &tree].into_iter().zip(&addresses) {
            expected.push(format!(
                "{binary} serve {} --bind {address}",
                fixtures.display()
            ));
            expected.push(format!("{binary} healthcheck {address}"));
        }
        for case in &CASES {
            for address in &addresses {
                for _ in 0..=SAMPLES {
                    expected.push(format!(
                        "curl --silent --show-error --output /dev/null --write-out \
                         %{{http_code}} %{{time_total}} http://{address}/iiif/3/{}/{}",
                        case.master, case.request
                    ));
                }
            }
        }
        expected.push(format!("stop {tree}"));
        expected.push(format!("stop {release}"));
        assert_eq!(ran, expected);
    }

    #[test]
    fn both_servers_are_stopped_when_a_request_fails() {
        let (_, ran) = refusal("curl ", &printed("500 0.001"));
        let stopped = ran
            .iter()
            .filter(|asked| asked.starts_with("stop "))
            .count();
        assert_eq!(stopped, 2);
    }

    #[test]
    fn a_server_that_never_becomes_healthy_is_stopped_and_named() {
        let log = RefCell::new(Vec::new());
        let failure = serve(
            &|_| Ok(failed("connection refused")),
            &|_| {
                Ok(Recorded {
                    log: &log,
                    binary: "iiif-server".to_owned(),
                })
            },
            Path::new("iiif-server"),
            Duration::ZERO,
        )
        .map(|(address, _)| address);
        assert_eq!(
            failure,
            Err("iiif-server: not healthy after 0 s: connection refused".to_owned())
        );
        assert_eq!(log.into_inner(), ["stop iiif-server"]);
    }

    #[test]
    fn a_dropped_server_has_ended() {
        let server = start(Command::new("sleep").arg("30")).expect("sleep starts");
        let mut alive = Command::new("kill");
        alive.args(["-0", &server.0.id().to_string()]);
        value(&output, &mut alive).expect("the server runs until it is dropped");
        drop(server);
        value(&output, &mut alive).expect_err("the server has ended");
    }

    #[test]
    fn a_server_that_cannot_be_started_is_named() {
        let failure =
            start(&mut Command::new("no-such-server")).expect_err("there is no such program");
        assert!(failure.starts_with("no-such-server: "), "{failure}");
    }

    #[test]
    fn the_report_is_a_line_a_case_and_is_added_to_the_summary() {
        let scratch = TempDir::new().expect("a scratch directory");
        let summary = scratch.path().join("summary.md");
        fs::write(&summary, "before\n").expect("the summary is written");
        let timings = [timing(3400, 4080), timing(1_372_800, 1_372_800)];
        let first =
            "TIFF tile, native: 3.4 ms in the last release, 4.1 ms in this tree, ratio 1.20";
        let second =
            "TIFF tile, native: 1372.8 ms in the last release, 1372.8 ms in this tree, ratio 1.00";
        for path in [None, Some(summary.as_path())] {
            let mut out = Vec::new();
            report(&timings, &mut out, path).expect("the report is written");
            assert_eq!(out, format!("{first}\n{second}\n").into_bytes());
        }
        assert_eq!(
            fs::read_to_string(&summary).expect("the summary is read"),
            format!("before\n- {first}\n- {second}\n")
        );
    }
}
