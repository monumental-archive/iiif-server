// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Whether one output format takes far longer than another.
//!
//! The comparison with the last release finds a format that became slower,
//! and never one that was slow when it first shipped. This one compares the
//! formats with each other: one picture at one size, so that all that
//! differs is the encoder.

use core::{
    fmt::{self, Display, Formatter},
    net::SocketAddr,
    time::Duration,
};
use std::io::Read;

use serde::Deserialize as _;
use serde_json::Value;

use crate::{
    Run,
    audit::{self, Findings},
    local::Spawn,
    released, reply,
};

/// The picture, without its format: the largest output the default limits
/// allow, where the encoder is most of the time.
const PICTURE: &str = "iiif/3/rgb_pyramid.tif/full/^max/0/default";

/// The document that names every format the server writes: the 2.1
/// `info.json`, whose profile lists them all. The 3.0 one leaves out those
/// its level implies.
const DOCUMENT: &str = "iiif/2/rgb_pyramid.tif/info.json";

/// The format the others are held to.
const JPEG: &str = "jpg";

/// How many times as long as JPEG a format may take.
const MOST: u32 = 4;

/// How many requests a time is the fastest of. Only the fastest repeats
/// from run to run on a busy machine.
const SAMPLES: usize = 15;

/// How long the picture takes in one format.
#[derive(Debug, PartialEq, Eq)]
struct Timing {
    /// The format, by its extension.
    format: String,
    /// The fastest request for it.
    taken: Duration,
}

/// How long the picture takes in every format.
#[derive(Debug, PartialEq, Eq)]
struct Timings {
    /// The fastest request for a JPEG.
    jpeg: Duration,
    /// Every other format.
    others: Vec<Timing>,
}

impl Display for Timing {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let milliseconds = self.taken.div_duration_f64(Duration::from_millis(1));
        write!(f, "{}: {milliseconds:.1} ms", self.format)
    }
}

/// Time the picture in every format on this tree's server, and judge the
/// formats against JPEG.
///
/// # Errors
///
/// The server cannot be built, started or reached, or a request is not
/// answered with an image.
#[inline]
pub fn check<P, O>(run: Run<'_>, spawn: Spawn<'_, P, O>) -> Result<Findings, String>
where
    O: Read + Send + 'static,
{
    let server = audit::serve(run, spawn, &[])?;
    let timings = Timings {
        jpeg: fastest(run, server.address(), JPEG)?,
        others: offered(run, server.address())?
            .into_iter()
            .filter(|format| format != JPEG)
            .map(|format| {
                let taken = fastest(run, server.address(), &format)?;
                Ok(Timing { format, taken })
            })
            .collect::<Result<_, String>>()?,
    };
    Ok(timings.findings())
}

impl Timings {
    /// A line for each format, and the faults: each that takes more than
    /// [`MOST`] times what JPEG takes.
    fn findings(&self) -> Findings {
        let jpeg = Timing {
            format: JPEG.to_owned(),
            taken: self.jpeg,
        };
        let mut measured = vec![jpeg.to_string()];
        let mut slow = Vec::new();
        for timing in &self.others {
            let line = format!(
                "{timing}, {:.2} times JPEG",
                timing.taken.div_duration_f64(self.jpeg)
            );
            if timing.taken > self.jpeg.saturating_mul(MOST) {
                slow.push(format!("{line}, more than {MOST}"));
            }
            measured.push(line);
        }
        Findings::new(measured, slow)
    }
}

/// The formats `server` says it writes.
///
/// # Errors
///
/// There is no answer, or it does not list them.
fn offered(run: Run<'_>, server: SocketAddr) -> Result<Vec<String>, String> {
    let url = format!("http://{server}/{DOCUMENT}");
    let document = released::get(run, &url, released::LIMIT, &[])?;
    serde_json::from_str::<Value>(&document)
        .ok()
        .and_then(|parsed| Vec::deserialize(parsed.pointer("/profile/1/formats")?).ok())
        .filter(|formats| !formats.is_empty())
        .ok_or_else(|| format!("{url}: no list of formats: {document}"))
}

/// The fastest of [`SAMPLES`] requests for the picture in `format`, after
/// one that is not counted.
///
/// # Errors
///
/// As [`time`], for any of them.
fn fastest(run: Run<'_>, server: SocketAddr, format: &str) -> Result<Duration, String> {
    let url = format!("http://{server}/{PICTURE}.{format}");
    time(run, &url)?;
    (0..SAMPLES).try_fold(Duration::MAX, |fastest, _| {
        time(run, &url).map(|taken| fastest.min(taken))
    })
}

/// How long the answer to `url` takes.
///
/// # Errors
///
/// There is no answer, its status is not 200, or `curl` prints no time.
fn time(run: Run<'_>, url: &str) -> Result<Duration, String> {
    let reply = reply::to(run, url, &[]).map_err(|failure| format!("{url}: {failure}"))?;
    reply
        .taken()
        .filter(|_| reply.status == "200")
        .ok_or_else(|| {
            format!(
                "{url}: {} {}, expected 200 and a time",
                reply.status, reply.seconds
            )
        })
}

#[cfg(test)]
mod tests {
    use core::{
        cell::{Cell, RefCell},
        num::NonZero,
    };
    use std::fs::File;

    use iiif_core::{
        codec::{DEFAULT_MAX_DECODE_PIXELS, open_master},
        colour::Engine,
        info::Limits,
        v2::info_json,
    };

    use super::*;
    use crate::{failed, failure_of, line, printed, repository};

    /// What the server writes when it starts.
    const LOG: &[u8] = b"listening on http://127.0.0.1:40001, serving x\n";

    /// The document as this tree's server writes it.
    fn document() -> String {
        let file = File::open(repository("tests/fixtures/rgb_pyramid.tif")).expect("a fixture");
        let master = open_master(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
            .expect("the fixture opens");
        let limits = Limits::new(
            NonZero::<u32>::MAX,
            NonZero::<u32>::MAX,
            NonZero::<u64>::MAX,
        );
        info_json("http://127.0.0.1:40001/x", &master.describe(), limits)
    }

    /// JPEG at 100 ms and `format` at `taken` ms.
    fn timings(format: &'static str, taken: u64) -> Timings {
        Timings {
            jpeg: Duration::from_millis(100),
            others: vec![Timing {
                format: format.to_owned(),
                taken: Duration::from_millis(taken),
            }],
        }
    }

    #[test]
    fn a_format_at_more_than_four_times_jpeg_is_red_by_its_name() {
        for (taken, ratio) in [(390, "3.90"), (400, "4.00")] {
            assert_eq!(
                timings("gif", taken).findings(),
                Findings::new(
                    vec![
                        "jpg: 100.0 ms".to_owned(),
                        format!("gif: {taken}.0 ms, {ratio} times JPEG"),
                    ],
                    Vec::new()
                )
            );
        }
        assert_eq!(
            timings("gif", 410).findings(),
            Findings::new(
                vec![
                    "jpg: 100.0 ms".to_owned(),
                    "gif: 410.0 ms, 4.10 times JPEG".to_owned()
                ],
                vec!["gif: 410.0 ms, 4.10 times JPEG, more than 4".to_owned()],
            )
        );
    }

    #[test]
    fn every_slow_format_is_named() {
        let mut both = timings("gif", 410);
        both.others.extend(timings("png", 500).others);
        assert_eq!(
            both.findings(),
            Findings::new(
                vec![
                    "jpg: 100.0 ms".to_owned(),
                    "gif: 410.0 ms, 4.10 times JPEG".to_owned(),
                    "png: 500.0 ms, 5.00 times JPEG".to_owned(),
                ],
                vec![
                    "gif: 410.0 ms, 4.10 times JPEG, more than 4".to_owned(),
                    "png: 500.0 ms, 5.00 times JPEG, more than 4".to_owned(),
                ]
            )
        );
    }

    #[test]
    fn every_format_is_timed_on_the_one_picture() {
        let asked = RefCell::new(Vec::new());
        let found = check(
            &|command| {
                let said = line(command);
                Ok(said.split_once("http://").map_or_else(
                    || printed(""),
                    |(_, url)| {
                        asked.borrow_mut().push(url.to_owned());
                        match url.rsplit_once('.') {
                            Some((_, "json")) => printed(&document()),
                            Some((_, "jpg")) => printed("200 0.100"),
                            _ => printed("200 0.200"),
                        }
                    },
                ))
            },
            &|_| Ok(((), LOG)),
        )
        .expect("every request is answered");
        let others = ["gif", "jp2", "pdf", "png", "tif", "webp"]
            .map(|format| format!("{format}: 200.0 ms, 2.00 times JPEG"));
        assert_eq!(
            found,
            Findings::new(
                [vec!["jpg: 100.0 ms".to_owned()], others.to_vec()].concat(),
                Vec::new()
            )
        );
        let mut urls = asked.into_inner();
        urls.dedup();
        let mut expected = ["jpg", "gif", "jp2", "pdf", "png", "tif", "webp"]
            .map(|format| format!("127.0.0.1:40001/{PICTURE}.{format}"))
            .to_vec();
        expected.insert(1, format!("127.0.0.1:40001/{DOCUMENT}"));
        assert_eq!(urls, expected);
    }

    #[test]
    fn the_server_names_its_seven_formats() {
        let named = offered(
            &|_| Ok(printed(&document())),
            SocketAddr::from(([127, 0, 0, 1], 40001)),
        );
        let seven = ["gif", "jp2", "jpg", "pdf", "png", "tif", "webp"];
        assert_eq!(named, Ok(seven.map(str::to_owned).to_vec()));
    }

    #[test]
    fn a_document_without_a_list_of_formats_is_refused() {
        for document in [
            "<html>",
            r#"{"profile":["level2"]}"#,
            r#"{"profile":["level2",{"formats":"gif"}]}"#,
            r#"{"profile":["level2",{"formats":[]}]}"#,
        ] {
            assert_eq!(
                offered(
                    &|_| Ok(printed(document)),
                    SocketAddr::from(([127, 0, 0, 1], 40001))
                ),
                Err(format!(
                    "http://127.0.0.1:40001/{DOCUMENT}: no list of formats: {document}"
                ))
            );
        }
    }

    #[test]
    fn the_first_request_is_not_counted_and_the_fastest_is_the_time() {
        let asked = Cell::new(0_u32);
        let taken = fastest(
            &|_| {
                asked.set(asked.get() + 1);
                Ok(printed(match asked.get() {
                    1 => "200 0.001",
                    16 => "200 0.002",
                    _ => "200 0.003",
                }))
            },
            SocketAddr::from(([127, 0, 0, 1], 6363)),
            "png",
        );
        assert_eq!(taken, Ok(Duration::from_millis(2)));
        assert_eq!(asked.get(), 16);
    }

    #[test]
    fn a_request_that_fails_is_an_error_not_a_time() {
        for (answer, said) in [
            (
                printed("500 0.000300"),
                "500 0.000300, expected 200 and a time",
            ),
            (printed("200 soon"), "200 soon, expected 200 and a time"),
            (printed("200 -1"), "200 -1, expected 200 and a time"),
            (
                failed("curl: (7) refused"),
                &failure_of("curl", "curl: (7) refused"),
            ),
        ] {
            assert_eq!(
                time(&|_| Ok(answer.clone()), "http://x"),
                Err(format!("http://x: {said}"))
            );
        }
    }
}
