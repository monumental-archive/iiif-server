// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! How long this tree's server takes for the requests of a viewer, beside
//! the other servers anyone can run, and beside libvips.
//!
//! `docs/bench/scoreboard.md` says how the table is made and how to read
//! it. A row this server loses is a fact, and no fault. A table with a hole
//! in it is one: a server that does not start, a request with no answer, or
//! this server answering with an error.

use core::{
    fmt::{self, Display, Formatter},
    iter,
    net::SocketAddr,
    time::Duration,
};
use std::{
    fs::{self, File},
    io::{self, BufWriter, Read, Write},
    path::Path,
    process::Command,
    time::Instant,
};

use crate::{
    Run,
    audit::{self, Findings},
    container::{self, Service},
    health,
    local::{self, Spawn},
    repository, value,
};

/// How many requests, or fresh starts, a figure is of.
const SAMPLES: usize = 30;

/// How many seconds one answer may take.
const LONGEST: &str = "300";

/// How long a container may take to answer its first probe.
const START: Duration = Duration::from_secs(90);

/// What the table shows where a figure is missing.
const HOLE: &str = "no figure";

/// What makes the image of Cantaloupe, which publishes none.
const RECIPE: &str = "tools/bench/cantaloupe";

/// What precedes Cantaloupe's commit in its recipe.
const PIN: &str = "ARG CANTALOUPE_SHA=";

/// The image that `IIPImage` publishes.
const IIPIMAGE: &str = "iipsrv/iipsrv:1.3@sha256:\
                        a1ce6fe828afc91893a03b41b360a50d84f905a96b410391ce4f8be636577353";

/// A picture, and the masters made of it.
struct Picture {
    /// How many pixels wide it is.
    width: u32,
    /// How many pixels high it is.
    height: u32,
    /// Its masters.
    masters: &'static [Master],
}

/// One master.
struct Master {
    /// Its file.
    file: &'static str,
    /// The command that makes it, `MASTER`, of the picture, `PICTURE`.
    made: &'static str,
    /// The option by which libvips opens it at a quarter of its size.
    quarter: &'static str,
}

/// The masters: a scan of 6500 by 4300 pixels, which tiles of 1024 do not
/// divide, one of 6144 by 4096, which they do, and one of 165 megapixels.
const PICTURES: [Picture; 3] = [
    Picture {
        width: 6500,
        height: 4300,
        masters: &[
            Master {
                file: "scan_pyr_deflate.tif",
                made: "vips tiffsave PICTURE MASTER --tile --tile-width 256 --tile-height 256 \
                       --pyramid --compression deflate",
                quarter: "page=2",
            },
            Master {
                file: "scan_pyr_jpeg.tif",
                made: "vips tiffsave PICTURE MASTER --tile --tile-width 256 --tile-height 256 \
                       --pyramid --compression jpeg --Q 90",
                quarter: "page=2",
            },
            Master {
                file: "scan_plain.jpg",
                made: "vips jpegsave PICTURE MASTER --Q 92",
                quarter: "shrink=4",
            },
            Master {
                file: "scan_partial_ll.jp2",
                made: "opj_compress -i PICTURE -o MASTER -t 1024,1024 -n 6",
                quarter: "page=2",
            },
            Master {
                file: "scan_partial_r20.jp2",
                made: "opj_compress -i PICTURE -o MASTER -t 1024,1024 -n 6 -r 20 -I",
                quarter: "page=2",
            },
            Master {
                file: "scan_untiled_ll.jp2",
                made: "opj_compress -i PICTURE -o MASTER -c [256,256] -n 6",
                quarter: "page=2",
            },
            Master {
                file: "scan_ht_ll.j2c",
                made: "ojph_compress -i PICTURE -o MASTER -tile_size {1024,1024} -num_decomps 6 \
                       -reversible true",
                quarter: "page=2",
            },
            Master {
                file: "scan_ht_lossy.j2c",
                made: "ojph_compress -i PICTURE -o MASTER -tile_size {1024,1024} -num_decomps 6 \
                       -reversible false",
                quarter: "page=2",
            },
        ],
    },
    Picture {
        width: 6144,
        height: 4096,
        masters: &[
            Master {
                file: "exact_ll.jp2",
                made: "opj_compress -i PICTURE -o MASTER -t 1024,1024 -n 6",
                quarter: "page=2",
            },
            Master {
                file: "exact_ht_ll.j2c",
                made: "ojph_compress -i PICTURE -o MASTER -tile_size {1024,1024} -num_decomps 6 \
                       -reversible true",
                quarter: "page=2",
            },
        ],
    },
    Picture {
        width: 15000,
        height: 11000,
        masters: &[
            Master {
                file: "large_partial_ll.jp2",
                made: "opj_compress -i PICTURE -o MASTER -t 1024,1024 -n 7",
                quarter: "page=2",
            },
            Master {
                file: "large_ht_ll.j2c",
                made: "ojph_compress -i PICTURE -o MASTER -tile_size {1024,1024} -num_decomps 7 \
                       -reversible true",
                quarter: "page=2",
            },
        ],
    },
];

/// One request, made on every master.
struct Request {
    /// What it is called in the table.
    name: &'static str,
    /// Its path, after the identifier.
    path: &'static str,
    /// The media types that answer it.
    types: &'static [&'static str],
    /// The command of libvips that makes the same picture, `OUTPUT`, of
    /// `MASTER`, or of the master at a quarter of its size, `QUARTER`.
    vips: Option<&'static str>,
}

/// What a viewer asks for.
const REQUESTS: [Request; 4] = [
    Request {
        name: "native tile",
        path: "2048,2048,512,512/max/0/default.jpg",
        types: &["image/jpeg"],
        vips: Some("vips crop MASTER OUTPUT 2048 2048 512 512"),
    },
    Request {
        name: "reduced tile",
        path: "2048,2048,2048,2048/512,/0/default.jpg",
        types: &["image/jpeg"],
        vips: Some("vips crop QUARTER OUTPUT 512 512 512 512"),
    },
    Request {
        name: "whole to 512 wide",
        path: "full/512,/0/default.jpg",
        types: &["image/jpeg"],
        vips: Some("vips thumbnail MASTER OUTPUT 512"),
    },
    Request {
        name: "info.json",
        path: "info.json",
        types: &["application/ld+json", "application/json"],
        vips: None,
    },
];

/// A row of the table: a request on a master.
struct Row {
    /// The master.
    master: &'static Master,
    /// The request.
    request: &'static Request,
}

/// One answer.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Answer {
    /// What was asked for, after so long.
    Served(Duration),
    /// Something else: its status, and its media type under a 200.
    Refused(String),
    /// None, and why.
    Lost(String),
}

/// What a server scores in one row.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Cell {
    /// It serves the request.
    Timed {
        /// The median.
        median: Duration,
        /// The fastest of the slowest 1%.
        slowest: Duration,
    },
    /// It does not, and this is what it answers.
    Refused(String),
    /// There is no figure, and why.
    Missing(String),
}

/// What a server scores in every row.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Scores {
    /// Asked again and again.
    warm: Vec<Cell>,
    /// Asked once after each fresh start.
    cold: Vec<Cell>,
}

/// How a server is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// Again and again, by one that has answered before.
    Warm,
    /// Once, after a fresh start.
    Cold,
}

impl Display for Pass {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Warm => "warm",
            Self::Cold => "cold",
        })
    }
}

/// A column of the table.
struct Entry {
    /// The name of what is timed.
    name: &'static str,
    /// Its version.
    version: String,
    /// What it scores, or why it could not be started.
    scores: Result<Scores, String>,
}

/// The table.
struct Table {
    /// The names of the rows.
    rows: Vec<String>,
    /// This tree's server.
    ours: Entry,
    /// What it is compared with.
    others: Vec<Entry>,
}

/// Asks a started server, by where it answers.
type Work<'work> = &'work mut dyn FnMut(SocketAddr);

/// Starts a server afresh, does the work, and stops the server.
type Host<'host> = &'host dyn Fn(Work<'_>) -> Result<(), String>;

/// Time this tree's server, the other servers and libvips on the same
/// masters, and lay out what each scored.
///
/// # Errors
///
/// The masters cannot be made, or the machine or the tree cannot be named.
#[inline]
pub fn check<P, O>(run: Run<'_>, spawn: Spawn<'_, P, O>) -> Result<Findings, String>
where
    O: Read + Send + 'static,
{
    compare(run, spawn, &PICTURES)
}

/// As [`check`], on the masters of `pictures`.
///
/// # Errors
///
/// As [`check`].
fn compare<P, O>(
    run: Run<'_>,
    spawn: Spawn<'_, P, O>,
    pictures: &'static [Picture],
) -> Result<Findings, String>
where
    O: Read + Send + 'static,
{
    let runner = runner(run)?;
    let commit = value(
        run,
        Command::new("git")
            .arg("-C")
            .arg(repository(""))
            .args(["describe", "--always", "--exclude=*", "--abbrev=40"])
            .arg("--dirty"),
    )?;
    let scratch = tempfile::tempdir().map_err(|err| format!("a scratch directory: {err}"))?;
    // The scratch directory is its owner's alone, and Cantaloupe runs as
    // another user.
    let masters = scratch.path().join("masters");
    fs::create_dir_all(&masters).map_err(|err| format!("{}: {err}", masters.display()))?;
    for picture in pictures {
        make(run, picture, scratch.path(), &masters)?;
    }
    let rows: Vec<_> = pictures
        .iter()
        .flat_map(|picture| picture.masters)
        .flat_map(|master| REQUESTS.iter().map(move |request| Row { master, request }))
        .collect();
    let ours = this_server(run, spawn, &rows, &masters);
    let mut others = cantaloupe(run, &rows, &masters)?;
    others.push(iipimage(run, &rows, &masters));
    others.push(libvips(
        run,
        &rows,
        &masters,
        &scratch.path().join("output.jpg"),
    )?);
    let table = Table {
        rows: rows
            .iter()
            .map(|row| format!("`{}`, {}", row.master.file, row.request.name))
            .collect(),
        ours,
        others,
    };
    Ok(table.findings(&commit, &runner))
}

/// This tree's server, with its defaults.
fn this_server<P, O>(run: Run<'_>, spawn: Spawn<'_, P, O>, rows: &[Row], masters: &Path) -> Entry
where
    O: Read + Send + 'static,
{
    Entry {
        name: "iiif-server",
        version: env!("CARGO_PKG_VERSION").to_owned(),
        scores: audit::build(run).and_then(|binary| {
            scores(run, rows, "iiif/3", &|work| {
                let server = local::start(
                    spawn,
                    Command::new(&binary).arg("serve").arg(masters),
                    health::LIMIT,
                )?;
                work(server.address());
                Ok(())
            })
        }),
    }
}

/// Cantaloupe, built by its recipe, without its cache of derivatives and
/// with it.
///
/// # Errors
///
/// The recipe pins no version.
fn cantaloupe(run: Run<'_>, rows: &[Row], masters: &Path) -> Result<Vec<Entry>, String> {
    let recipe = repository(RECIPE);
    let version = pinned(&recipe.join("Dockerfile"))?;
    let built = value(
        run,
        Command::new("docker")
            .args(["build", "--quiet"])
            .arg(&recipe),
    );
    let entry = |(name, properties)| Entry {
        name,
        version: version.clone(),
        scores: built.clone().and_then(|image| {
            let volume = format!(
                "{}:/opt/cantaloupe/cantaloupe.properties:ro",
                recipe.join(properties).display()
            );
            let service = Service {
                image: &image,
                options: &[
                    "--memory",
                    "4g",
                    "--env",
                    "JAVA_TOOL_OPTIONS=-Xmx2g",
                    "--volume",
                    &volume,
                ],
                port: "8182",
                probe: &["/busybox", "wget", "-qO-", "http://127.0.0.1:8182/health"],
                limit: START,
            };
            hosted(run, rows, masters, "iiif/3", &service)
        }),
    };
    Ok([
        ("Cantaloupe, cache off", "eval-cache-off.properties"),
        ("Cantaloupe, cache on", "eval-cache-on.properties"),
    ]
    .map(entry)
    .into())
}

/// `IIPImage`, from the image it publishes, without its log.
fn iipimage(run: Run<'_>, rows: &[Row], masters: &Path) -> Entry {
    let service = Service {
        image: IIPIMAGE,
        options: &[
            "--env",
            "FILESYSTEM_PREFIX=/imageroot/",
            "--env",
            "VERBOSITY=0",
        ],
        port: "80",
        probe: &["wget", "-qO-", "http://127.0.0.1/fcgi-bin/iipsrv.fcgi"],
        limit: START,
    };
    Entry {
        name: "IIPImage",
        version: IIPIMAGE.to_owned(),
        scores: hosted(run, rows, masters, "iiif", &service),
    }
}

/// libvips, by its command line, whose pictures go to `output`.
///
/// # Errors
///
/// It does not tell its version.
fn libvips(run: Run<'_>, rows: &[Row], masters: &Path, output: &Path) -> Result<Entry, String> {
    Ok(Entry {
        name: "libvips",
        version: value(run, Command::new("vips").arg("--version"))?,
        scores: commands(run, rows, masters, output),
    })
}

/// What `service`, run in a container, scores in `rows`. Its images are
/// under the path `root`.
///
/// # Errors
///
/// It does not start.
fn hosted(
    run: Run<'_>,
    rows: &[Row],
    masters: &Path,
    root: &str,
    service: &Service<'_>,
) -> Result<Scores, String> {
    scores(run, rows, root, &|work| {
        container::host(run, service, masters, |serving| {
            work(serving.address);
            Ok(())
        })
    })
}

/// The machine: its processors and its system.
///
/// # Errors
///
/// It is not Linux, where a container shares the machine's own kernel, or
/// `lscpu` leaves out what is read of it.
fn runner(run: Run<'_>) -> Result<String, String> {
    let described = value(run, Command::new("lscpu").env("LC_ALL", "C"))?;
    let field = |name: &str| {
        described
            .lines()
            .find_map(|line| line.trim_start().strip_prefix(name))
            .map(str::trim)
            .ok_or_else(|| format!("lscpu: no {name} {described}"))
    };
    let system = value(run, Command::new("uname").arg("-srm"))?;
    Ok(format!(
        "{} processors, {}, {system}",
        field("CPU(s):")?,
        field("Model name:")?
    ))
}

/// The version of Cantaloupe that `dockerfile` builds.
///
/// # Errors
///
/// The file cannot be read, or pins no commit.
fn pinned(dockerfile: &Path) -> Result<String, String> {
    let named = |why: String| format!("{}: {why}", dockerfile.display());
    fs::read_to_string(dockerfile)
        .map_err(|err| named(err.to_string()))?
        .lines()
        .find_map(|line| line.strip_prefix(PIN))
        .map(|commit| format!("develop at {commit}"))
        .ok_or_else(|| named(format!("no {PIN}")))
}

/// Draw `picture` in `scratch`, make its masters in `masters`, and remove
/// it.
///
/// # Errors
///
/// It cannot be written, or a command fails.
fn make(run: Run<'_>, picture: &Picture, scratch: &Path, masters: &Path) -> Result<(), String> {
    let drawn = scratch.join("picture.ppm");
    let named = |err: io::Error| format!("{}: {err}", drawn.display());
    let mut file = BufWriter::new(File::create(&drawn).map_err(named)?);
    draw(picture.width, picture.height, &mut file).map_err(named)?;
    for master in picture.masters {
        let path = masters.join(master.file);
        value(
            run,
            &mut command(master.made, &[("PICTURE", &drawn), ("MASTER", &path)]),
        )?;
    }
    fs::remove_file(&drawn).map_err(named)
}

/// Write a picture of `width` by `height` pixels to `out`, as a PPM: smooth
/// waves, red across, green down and blue along the diagonal.
///
/// # Errors
///
/// It cannot be written.
fn draw(width: u32, height: u32, out: &mut impl Write) -> io::Result<()> {
    write!(out, "P6\n{width} {height}\n255\n")?;
    let across: Vec<_> = (0..width).map(|x| wave(x, 211.0)).collect();
    for y in 0..height {
        let green = wave(y, 173.0);
        let row: Vec<_> = (y..)
            .zip(&across)
            .flat_map(|(along, &red)| [red, green, wave(along, 101.0)])
            .collect();
        out.write_all(&row)?;
    }
    out.flush()
}

/// The sample at `at` of a wave as long as `length` radians.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a sine makes this 0 to 255, and it is rounded: no value is changed"
)]
fn wave(at: u32, length: f64) -> u8 {
    (f64::from(at) / length)
        .sin()
        .mul_add(127.5, 127.5)
        .round_ties_even() as u8
}

/// The command `words` writes, each name of `paths` in it replaced by its
/// path.
fn command(words: &str, paths: &[(&str, &Path)]) -> Command {
    let mut filled = words.split_whitespace().map(|word| {
        paths.iter().fold(word.to_owned(), |filled, (name, path)| {
            filled.replace(name, &path.to_string_lossy())
        })
    });
    let mut command = Command::new(filled.next().unwrap_or_default());
    command.args(filled);
    command
}

/// What the server that `host` starts scores in `rows`. Its images are
/// under the path `root`.
///
/// # Errors
///
/// It does not start.
fn scores(run: Run<'_>, rows: &[Row], root: &str, host: Host<'_>) -> Result<Scores, String> {
    let ask = |server: SocketAddr, row: &Row| {
        let Row { master, request } = row;
        let url = format!("http://{server}/{root}/{}/{}", master.file, request.path);
        ask(run, &url, request.types)
    };
    let mut warm = Vec::new();
    host(&mut |server| {
        warm = rows
            .iter()
            .map(|row| repeated(|| ask(server, row)))
            .collect();
    })?;
    let mut first = vec![Vec::new(); rows.len()];
    for _ in 0..SAMPLES {
        host(&mut |server| {
            for (row, answers) in rows.iter().zip(&mut first) {
                answers.push(ask(server, row));
            }
        })?;
    }
    Ok(Scores {
        warm,
        cold: first.into_iter().map(Cell::of).collect(),
    })
}

/// What `ask` is answered, again and again, after once that is not counted.
/// What is not served that once is not asked for again.
fn repeated<A>(mut ask: A) -> Cell
where
    A: FnMut() -> Answer,
{
    let first = ask();
    if matches!(first, Answer::Served(_)) {
        Cell::of(iter::repeat_with(ask).take(SAMPLES).collect())
    } else {
        Cell::of(vec![first])
    }
}

/// Ask for `url`, which one of `types` answers.
fn ask(run: Run<'_>, url: &str, types: &[&str]) -> Answer {
    let written = value(
        run,
        Command::new("curl")
            .args(["--silent", "--show-error", "--output", "/dev/null"])
            .args(["--max-time", LONGEST, "--write-out"])
            .arg("%{http_code} %{time_total} %{content_type}")
            .arg(url),
    );
    match written {
        Ok(line) => answer(&line, types),
        Err(failure) => Answer::Lost(failure),
    }
}

/// The answer that `line`, which `curl` wrote, is to a request that one of
/// `types` answers.
fn answer(line: &str, types: &[&str]) -> Answer {
    let mut words = line.splitn(3, ' ');
    let status = words.next().unwrap_or_default();
    let taken = words
        .next()
        .and_then(|seconds| seconds.parse().ok())
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok());
    let media = words
        .next()
        .and_then(|written| written.split(';').next())
        .unwrap_or_default();
    match (status, taken) {
        (_, None) => Answer::Lost(format!("curl wrote {line:?}")),
        ("200", Some(time)) if types.contains(&media) => Answer::Served(time),
        ("200", Some(_)) => Answer::Refused(format!("200 {media}")),
        (_, Some(_)) => Answer::Refused(status.to_owned()),
    }
}

impl Cell {
    /// What `answers` to one request come to.
    fn of(answers: Vec<Answer>) -> Self {
        let mut times = Vec::new();
        let mut others = Vec::new();
        for given in answers {
            match given {
                Answer::Served(taken) => times.push(taken),
                Answer::Refused(status) => others.push(status),
                Answer::Lost(why) => return Self::Missing(why),
            }
        }
        others.dedup();
        match (others.as_slice(), times.is_empty()) {
            ([], _) => Self::timed(times),
            ([status], true) => Self::Refused(status.clone()),
            (_, _) => Self::Missing(format!(
                "{} served, others answered {}",
                times.len(),
                others.join(", ")
            )),
        }
    }

    /// The figures of `times`.
    fn timed(mut times: Vec<Duration>) -> Self {
        times.sort_unstable();
        let at = |index: usize| times.get(index).copied();
        at(times.len() / 2)
            .zip(at(times.len().saturating_mul(99) / 100))
            .map_or_else(
                || Self::Missing("never asked".to_owned()),
                |(median, slowest)| Self::Timed { median, slowest },
            )
    }

    /// The figures of a command, less what it takes to `start`.
    fn less(self, start: Duration) -> Self {
        match self {
            Self::Timed { median, slowest } => median
                .checked_sub(start)
                .zip(slowest.checked_sub(start))
                .map_or_else(
                    || Self::Missing(format!("no slower than the {start:?} it takes to start")),
                    |(typical, worst)| Self::Timed {
                        median: typical,
                        slowest: worst,
                    },
                ),
            Self::Refused(_) | Self::Missing(_) => self,
        }
    }

    /// As it is written in the table, beside what this server scores.
    fn beside(&self, ours: Option<&Self>) -> String {
        let written = self.to_string();
        match (self, ours) {
            (
                Self::Timed { median, slowest: _ },
                Some(Self::Timed {
                    median: held,
                    slowest: _,
                }),
            ) => format!("{written}, {:.2}x", median.div_duration_f64(*held)),
            _ => written,
        }
    }
}

impl Display for Cell {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timed { median, slowest } => {
                let milliseconds =
                    |time: &Duration| time.div_duration_f64(Duration::from_millis(1));
                write!(
                    f,
                    "{:.2} / {:.2}",
                    milliseconds(median),
                    milliseconds(slowest)
                )
            }
            Self::Refused(answered) => f.write_str(answered),
            Self::Missing(_) => f.write_str(HOLE),
        }
    }
}

/// What the commands of libvips score in `rows`, on the files of `masters`,
/// writing `output`. A command starts afresh each time, so its figure is
/// the same cold and warm.
///
/// # Errors
///
/// `vips` does not start.
fn commands(run: Run<'_>, rows: &[Row], masters: &Path, output: &Path) -> Result<Scores, String> {
    let start = match timing(run, Command::new("vips").arg("--version")) {
        Cell::Timed { median, slowest: _ } => median,
        Cell::Refused(why) | Cell::Missing(why) => return Err(why),
    };
    let scored: Vec<_> = rows
        .iter()
        .map(|Row { master, request }| {
            let path = masters.join(master.file);
            let quarter = format!("{}[{}]", path.display(), master.quarter);
            request.vips.map_or_else(
                || Cell::Refused("none".to_owned()),
                |words| {
                    let paths = [
                        ("MASTER", path.as_path()),
                        ("QUARTER", Path::new(&quarter)),
                        ("OUTPUT", output),
                    ];
                    timing(run, &mut command(words, &paths)).less(start)
                },
            )
        })
        .collect();
    Ok(Scores {
        warm: scored.clone(),
        cold: scored,
    })
}

/// How long `command` takes from its start to its end.
fn timing(run: Run<'_>, command: &mut Command) -> Cell {
    repeated(|| {
        let started = Instant::now();
        match value(run, command) {
            Ok(_) => Answer::Served(started.elapsed()),
            Err(failure) => Answer::Lost(failure),
        }
    })
}

impl Entry {
    /// What it scores in `pass`, row by row: nothing where it did not start.
    fn cells(&self, pass: Pass) -> &[Cell] {
        self.scores.as_ref().map_or(&[], |scores| match pass {
            Pass::Warm => &scores.warm,
            Pass::Cold => &scores.cold,
        })
    }
}

impl Table {
    /// What it was made of and the table of each pass, and the faults: a
    /// server that did not start, a row with no figure, and a row this
    /// server does not serve.
    fn findings(&self, commit: &str, runner: &str) -> Findings {
        let entries = || iter::once(&self.ours).chain(&self.others);
        let mut measured = vec![format!("commit {commit}"), format!("runner: {runner}")];
        measured.extend(entries().map(|entry| format!("{}: {}", entry.name, entry.version)));
        measured.extend([Pass::Warm, Pass::Cold].map(|pass| self.written(pass)));

        let mut faults: Vec<_> = entries()
            .filter_map(|entry| {
                let why = entry.scores.as_ref().err()?;
                Some(format!("{}: {why}", entry.name))
            })
            .collect();
        for pass in [Pass::Warm, Pass::Cold] {
            for entry in entries() {
                faults.extend(
                    self.rows
                        .iter()
                        .zip(entry.cells(pass))
                        .filter_map(|(row, cell)| match cell {
                            Cell::Missing(why) => {
                                Some(format!("{}, {pass}, {row}: {HOLE}: {why}", entry.name))
                            }
                            Cell::Timed {
                                median: _,
                                slowest: _,
                            }
                            | Cell::Refused(_) => None,
                        }),
                );
            }
            faults.extend(
                self.rows
                    .iter()
                    .zip(self.ours.cells(pass))
                    .filter_map(|(row, cell)| match cell {
                        Cell::Refused(answered) => Some(format!(
                            "{}, {pass}, {row}: answered {answered}",
                            self.ours.name
                        )),
                        Cell::Timed {
                            median: _,
                            slowest: _,
                        }
                        | Cell::Missing(_) => None,
                    }),
            );
        }
        Findings::new(measured, faults)
    }

    /// The table of `pass`, in Markdown, under a line that says what it is.
    fn written(&self, pass: Pass) -> String {
        let head: Vec<_> = ["request", self.ours.name]
            .into_iter()
            .chain(self.others.iter().map(|entry| entry.name))
            .map(str::to_owned)
            .collect();
        let rule = vec!["---".to_owned(); head.len()];
        let rows = self.rows.iter().enumerate().map(|(index, row)| {
            let ours = self.ours.cells(pass).get(index);
            let shown = |cell: Option<&Cell>, held| {
                cell.map_or_else(|| HOLE.to_owned(), |scored| scored.beside(held))
            };
            let mut cells = vec![row.clone(), shown(ours, None)];
            cells.extend(
                self.others
                    .iter()
                    .map(|entry| shown(entry.cells(pass).get(index), ours)),
            );
            cells
        });
        let lines: Vec<_> = [head, rule]
            .into_iter()
            .chain(rows)
            .map(|cells| format!("| {} |", cells.join(" | ")))
            .collect();
        format!(
            "{pass}: median / slowest 1% of {SAMPLES} in ms, and the median as a multiple of \
             {}'s\n\n{}",
            self.ours.name,
            lines.join("\n")
        )
    }
}

#[cfg(test)]
mod tests {
    use core::cell::{Cell as Counter, RefCell};
    use std::{process::Output, thread};

    use super::*;
    use crate::{failed, line, printed};

    /// What this tree's server writes when it starts.
    const LOG: &[u8] = b"listening on http://127.0.0.1:40001, serving x\n";

    /// A small picture with one master.
    const SMALL: [Picture; 1] = [Picture {
        width: 3,
        height: 2,
        masters: &[Master {
            file: "a.jp2",
            made: "opj_compress -i PICTURE -o MASTER -n 6",
            quarter: "page=2",
        }],
    }];

    /// So many milliseconds.
    fn ms(count: u64) -> Duration {
        Duration::from_millis(count)
    }

    /// A row served in `median` and `slowest` milliseconds.
    fn timed(median: u64, slowest: u64) -> Cell {
        Cell::Timed {
            median: ms(median),
            slowest: ms(slowest),
        }
    }

    /// A server that scores `cells`, warm and cold.
    fn entry(name: &'static str, cells: &[Cell]) -> Entry {
        Entry {
            name,
            version: format!("{name} 1.0"),
            scores: Ok(Scores {
                warm: cells.to_vec(),
                cold: cells.to_vec(),
            }),
        }
    }

    /// What is reported of three servers that score `ours`, `second` and
    /// `third` in two rows: whether it passed, what it measured and what
    /// went wrong.
    fn reported(ours: Entry, second: Entry, third: Entry) -> (bool, String, String) {
        let table = Table {
            rows: vec!["`a.jp2`, tile".to_owned(), "`a.jp2`, whole".to_owned()],
            ours,
            others: vec![second, third],
        };
        told(Ok(table.findings("c0ffee", "4 processors")))
    }

    /// What is reported of `found`.
    fn told(found: Result<Findings, String>) -> (bool, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let passed = audit::report(found, &mut out, &mut err, None).expect("it is written");
        let text = |written| String::from_utf8(written).expect("text");
        (passed, text(out), text(err))
    }

    #[test]
    fn the_table_holds_every_figure_and_its_ratio_and_a_lost_row_is_no_fault() {
        let table = "median / slowest 1% of 30 in ms, and the median as a multiple of ours's\n\
                     \n\
                     | request | ours | second | third |\n\
                     | --- | --- | --- | --- |\n\
                     | `a.jp2`, tile | 10.00 / 12.00 | 25.00 / 40.00, 2.50x | 501 |\n\
                     | `a.jp2`, whole | 20.00 / 21.00 | 5.00 / 6.00, 0.25x | 30.00 / 30.00, 1.50x |\n";
        assert_eq!(
            reported(
                entry("ours", &[timed(10, 12), timed(20, 21)]),
                entry("second", &[timed(25, 40), timed(5, 6)]),
                entry("third", &[Cell::Refused("501".to_owned()), timed(30, 30)]),
            ),
            (
                true,
                format!(
                    "commit c0ffee\nrunner: 4 processors\nours: ours 1.0\nsecond: second 1.0\n\
                     third: third 1.0\nwarm: {table}cold: {table}"
                ),
                String::new()
            )
        );
    }

    #[test]
    fn a_row_without_a_figure_is_red_by_its_server() {
        let (passed, out, err) = reported(
            entry("ours", &[timed(10, 12), timed(20, 21)]),
            entry(
                "second",
                &[timed(25, 40), Cell::Missing("timed out".to_owned())],
            ),
            entry("third", &[timed(1, 1), timed(1, 1)]),
        );
        assert!(!passed);
        assert!(
            out.contains("| `a.jp2`, whole | 20.00 / 21.00 | no figure | 1.00 / 1.00, 0.05x |"),
            "{out}"
        );
        assert_eq!(
            err,
            "second, warm, `a.jp2`, whole: no figure: timed out\n\
             second, cold, `a.jp2`, whole: no figure: timed out\n"
        );
    }

    #[test]
    fn a_row_this_server_does_not_serve_is_red() {
        let (passed, out, err) = reported(
            entry("ours", &[Cell::Refused("500".to_owned()), timed(20, 21)]),
            entry("second", &[timed(25, 40), timed(5, 6)]),
            entry("third", &[timed(1, 1), timed(1, 1)]),
        );
        assert!(!passed);
        assert!(
            out.contains("| `a.jp2`, tile | 500 | 25.00 / 40.00 | 1.00 / 1.00 |"),
            "{out}"
        );
        assert_eq!(
            err,
            "ours, warm, `a.jp2`, tile: answered 500\n\
             ours, cold, `a.jp2`, tile: answered 500\n"
        );
    }

    #[test]
    fn a_server_that_did_not_start_is_red_once_and_the_others_are_shown() {
        let mut absent = entry("second", &[]);
        absent.scores = Err("no such image".to_owned());
        let (passed, out, err) = reported(
            entry("ours", &[timed(10, 12), timed(20, 21)]),
            absent,
            entry("third", &[timed(5, 6), timed(1, 1)]),
        );
        assert!(!passed);
        assert!(
            out.contains("| `a.jp2`, tile | 10.00 / 12.00 | no figure | 5.00 / 6.00, 0.50x |"),
            "{out}"
        );
        assert_eq!(err, "second: no such image\n");
    }

    #[test]
    fn an_answer_is_a_time_only_under_a_200_of_the_type_asked_for() {
        let refused = |what: &str| Answer::Refused(what.to_owned());
        let lost = |line: &str| Answer::Lost(format!("curl wrote {line:?}"));
        for (written, read) in [
            ("200 0.004 image/jpeg", Answer::Served(ms(4))),
            (
                "200 0.004 image/jpeg;profile=\"a b\"",
                Answer::Served(ms(4)),
            ),
            ("200 0.004 text/html", refused("200 text/html")),
            ("200 0.004", refused("200 ")),
            ("501 0.004 image/jpeg", refused("501")),
            ("200 soon image/jpeg", lost("200 soon image/jpeg")),
            ("200 -1 image/jpeg", lost("200 -1 image/jpeg")),
            ("", lost("")),
        ] {
            assert_eq!(answer(written, &["image/jpeg"]), read);
        }
    }

    #[test]
    fn a_figure_is_the_median_and_the_slowest_of_a_hundredth() {
        let served = |count: u64| (1..=count).rev().map(|n| Answer::Served(ms(n))).collect();
        assert_eq!(Cell::of(served(30)), timed(16, 30));
        assert_eq!(Cell::of(served(200)), timed(101, 199));
        assert_eq!(
            Cell::of(Vec::new()),
            Cell::Missing("never asked".to_owned())
        );
    }

    #[test]
    fn only_one_and_the_same_refusal_is_what_a_server_answers() {
        let refused = |status: &str| Answer::Refused(status.to_owned());
        let missing = |why: &str| Cell::Missing(why.to_owned());
        for (answers, cell) in [
            (
                vec![refused("501"), refused("501")],
                Cell::Refused("501".to_owned()),
            ),
            (
                vec![refused("501"), refused("500")],
                missing("0 served, others answered 501, 500"),
            ),
            (
                vec![Answer::Served(ms(1)), refused("503"), refused("503")],
                missing("1 served, others answered 503"),
            ),
            (
                vec![refused("501"), Answer::Lost("timed out".to_owned())],
                missing("timed out"),
            ),
        ] {
            assert_eq!(Cell::of(answers), cell);
        }
    }

    #[test]
    fn a_command_is_timed_less_its_start() {
        assert_eq!(timed(60, 90).less(ms(50)), timed(10, 40));
        assert_eq!(
            timed(40, 90).less(ms(50)),
            Cell::Missing("no slower than the 50ms it takes to start".to_owned())
        );
        let failed = Cell::Missing("no such file".to_owned());
        assert_eq!(failed.clone().less(ms(50)), failed);
    }

    #[test]
    fn the_first_answer_is_not_counted_and_a_refusal_is_not_repeated() {
        let asked = Counter::new(0_u64);
        let cell = repeated(|| {
            asked.set(asked.get() + 1);
            Answer::Served(ms(if asked.get() == 1 { 900 } else { 2 }))
        });
        assert_eq!((cell, asked.get()), (timed(2, 2), 31));
        asked.set(0);
        let refused = repeated(|| {
            asked.set(asked.get() + 1);
            Answer::Refused("501".to_owned())
        });
        assert_eq!((refused, asked.get()), (Cell::Refused("501".to_owned()), 1));
    }

    #[test]
    fn a_picture_is_waves_across_down_and_along_its_diagonal() {
        let mut drawn = Vec::new();
        draw(332, 273, &mut drawn).expect("it is written");
        let pixels = drawn
            .strip_prefix(b"P6\n332 273\n255\n")
            .expect("a PPM starts with its size");
        assert_eq!(pixels.len(), 332 * 273 * 3);
        assert_eq!(pixels.first_chunk(), Some(&[128, 128, 128]));
        assert_eq!(pixels.last_chunk(), Some(&[255, 255, 88]));
        assert_eq!(wave(994, 211.0), 0);
    }

    #[test]
    fn a_command_is_its_words_with_the_paths_in_place() {
        let filled = command(
            "vips crop QUARTER OUTPUT 512 512",
            &[
                ("QUARTER", Path::new("/a b/m.jp2[page=2]")),
                ("OUTPUT", Path::new("/o.jpg")),
            ],
        );
        assert_eq!(filled.get_program(), "vips");
        assert_eq!(
            filled.get_args().collect::<Vec<_>>(),
            ["crop", "/a b/m.jp2[page=2]", "/o.jpg", "512", "512"]
        );
    }

    /// As `lscpu` of util-linux 2.41 lays it out.
    #[test]
    fn the_runner_is_its_processors_and_its_system() {
        let described = "Architecture:        x86_64\n\
                         CPU(s):              4\n  \
                         On-line CPU(s) list: 0-3\n\
                         Vendor ID:           AuthenticAMD\n  \
                         Model name:          AMD EPYC 7763 64-Core Processor\n";
        let named = |text: &str| {
            runner(&|command| {
                Ok(printed(match line(command).as_str() {
                    "lscpu" => text,
                    "uname -srm" => "Linux 6.17.0 x86_64\n",
                    _ => "",
                }))
            })
        };
        assert_eq!(
            named(described),
            Ok("4 processors, AMD EPYC 7763 64-Core Processor, Linux 6.17.0 x86_64".to_owned())
        );
        assert_eq!(
            named("CPU(s): 4"),
            Err("lscpu: no Model name: CPU(s): 4".to_owned())
        );
    }

    #[test]
    fn the_version_of_cantaloupe_is_the_commit_its_recipe_pins() {
        let version = pinned(&repository(RECIPE).join("Dockerfile")).expect("it is pinned");
        let commit = version.strip_prefix("develop at ").expect("the branch");
        assert_eq!(commit.len(), 40);
        for (file, said) in [
            (
                repository("Cargo.toml"),
                "Cargo.toml: no ARG CANTALOUPE_SHA=",
            ),
            (repository("no-such-file"), "no-such-file: No such file"),
        ] {
            let failure = pinned(&file).expect_err("it pins nothing");
            assert!(failure.contains(said), "{failure}");
        }
    }

    #[test]
    fn a_machine_that_cannot_be_named_is_not_timed() {
        let refused = check::<(), &[u8]>(&|_| Err("lscpu: not found".to_owned()), &|_| {
            Err("started".to_owned())
        });
        assert_eq!(refused, Err("lscpu: not found".to_owned()));
    }

    #[test]
    fn a_master_that_cannot_be_made_is_the_failure() {
        let scratch = tempfile::tempdir().expect("a scratch directory");
        let [picture] = &SMALL;
        let refused = make(
            &|_| Ok(failed("no encoder")),
            picture,
            scratch.path(),
            scratch.path(),
        );
        assert_eq!(
            refused,
            Err("opj_compress ended with exit status: 1: no encoder".to_owned())
        );
    }

    /// Where the container of `image`, run with `options`, is said to
    /// answer: a port for each server.
    fn port_of(asked: &str) -> &'static str {
        if asked.contains("iipsrv") {
            "40004"
        } else if asked.contains("eval-cache-on") {
            "40003"
        } else {
            "40002"
        }
    }

    /// A machine with every tool, where Cantaloupe takes twice as long as
    /// this tree's server and answers 501 for a tile, and its cache or
    /// `IIPImage` takes a half. What was run is kept in `ran`.
    fn world(ran: &RefCell<Vec<String>>, asked: String) -> Output {
        let answered = match asked.split(' ').collect::<Vec<_>>().as_slice() {
            ["lscpu"] => "CPU(s): 4\nModel name: a processor\n",
            ["uname", ..] => "Linux 6 x86_64",
            ["git", ..] => "c0ffee",
            ["docker", "build", ..] => "sha256:cafe",
            ["docker", "run", ..] => port_of(&asked),
            ["docker", "port", "40002", _] => "127.0.0.1:40002",
            ["docker", "port", "40003", _] => "127.0.0.1:40003",
            ["docker", "port", "40004", _] => "127.0.0.1:40004",
            ["vips", "--version"] => "vips-8.19.0",
            ["vips", ..] => {
                thread::sleep(ms(5));
                ""
            }
            ["curl", .., url] => match (url.contains(":40002/"), url.ends_with("info.json")) {
                (_, true) => "200 0.001 application/ld+json",
                (true, _) if url.contains("512,512/max") => "501 0.001 text/html",
                (true, _) => "200 0.020 image/jpeg",
                (false, _) if url.contains(":40001/") => "200 0.010 image/jpeg",
                (false, _) => "200 0.005 image/jpeg",
            },
            _ => "",
        };
        ran.borrow_mut().push(asked);
        printed(answered)
    }

    #[test]
    fn every_server_is_asked_for_every_row_warm_and_after_thirty_fresh_starts() {
        let ran = RefCell::new(Vec::new());
        let starts = Counter::new(0_u32);
        let found = compare(
            &|command| Ok(world(&ran, line(command))),
            &|command| {
                let asked = line(command);
                assert!(asked.contains("iiif-server serve "), "{asked}");
                assert!(asked.contains("/masters "), "{asked}");
                starts.set(starts.get() + 1);
                Ok(((), LOG))
            },
            &SMALL,
        );
        let (passed, out, err) = told(found);
        assert_eq!((passed, err.as_str()), (true, ""), "{out}");
        for expected in [
            "commit c0ffee\n",
            "runner: 4 processors, a processor, Linux 6 x86_64\n",
            "Cantaloupe, cache on: develop at ",
            "libvips: vips-8.19.0\n",
        ] {
            assert!(out.contains(expected), "{expected}: {out}");
        }
        for (row, figures) in [
            (
                "native tile",
                "10.00 / 10.00 | 501 | 5.00 / 5.00, 0.50x | 5.00 / 5.00, 0.50x | ",
            ),
            (
                "whole to 512 wide",
                "10.00 / 10.00 | 20.00 / 20.00, 2.00x | 5.00 / 5.00, 0.50x | \
                 5.00 / 5.00, 0.50x | ",
            ),
            (
                "info.json",
                "1.00 / 1.00 | 1.00 / 1.00, 1.00x | 1.00 / 1.00, 1.00x | 1.00 / 1.00, 1.00x | \
                 none |",
            ),
        ] {
            let line = format!("| `a.jp2`, {row} | {figures}");
            assert_eq!(out.matches(&line).count(), 2, "{line} in {out}");
        }
        // One that stays up, and 30 that are asked once.
        assert_eq!(starts.get(), 31);
        let commands = ran.into_inner();
        let count = |words: &[&str]| {
            commands
                .iter()
                .filter(|asked| words.iter().all(|word| asked.contains(word)))
                .count()
        };
        assert_eq!(count(&["docker run ", "iipsrv"]), 31);
        assert_eq!(count(&["docker run ", "eval-cache-off.properties"]), 31);
        assert_eq!(count(&["docker run ", "eval-cache-on.properties"]), 31);
        assert_eq!(count(&["docker rm "]), 93);
        assert_eq!(count(&["127.0.0.1:40001/iiif/3/a.jp2/full/512,"]), 61);
        assert_eq!(count(&["127.0.0.1:40004/iiif/a.jp2/full/512,"]), 61);
        assert_eq!(
            count(&["127.0.0.1:40002/iiif/3/a.jp2/2048,2048,512,512"]),
            31
        );
        assert_eq!(count(&["vips crop ", "/masters/a.jp2[page=2] "]), 31);
        assert_eq!(
            count(&["vips thumbnail ", "/masters/a.jp2 ", "/output.jpg"]),
            31
        );
        assert_eq!(
            count(&["opj_compress ", "/picture.ppm ", "/masters/a.jp2 -n 6"]),
            1
        );
    }

    #[test]
    fn a_server_that_cannot_be_built_leaves_the_others_their_figures() {
        let ran = RefCell::new(Vec::new());
        let found = compare(
            &|command| {
                let asked = line(command);
                Ok(if asked.starts_with("docker build ") {
                    failed("no network")
                } else {
                    world(&ran, asked)
                })
            },
            &|_| Ok(((), LOG)),
            &SMALL,
        );
        let (passed, out, err) = told(found);
        assert!(!passed);
        assert_eq!(
            err,
            "Cantaloupe, cache off: docker ended with exit status: 1: no network\n\
             Cantaloupe, cache on: docker ended with exit status: 1: no network\n"
        );
        assert!(
            out.contains("10.00 / 10.00 | no figure | no figure | 5.00 / 5.00, 0.50x | "),
            "{out}"
        );
    }

    #[test]
    fn libvips_without_its_command_has_no_figures() {
        let refused = commands(
            &|_| Err("vips: not found".to_owned()),
            &[],
            Path::new("/masters"),
            Path::new("/output.jpg"),
        );
        assert_eq!(refused, Err("vips: not found".to_owned()));
    }
}
