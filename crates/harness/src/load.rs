// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What the server does under more requests than it can answer at once.
//!
//! It answers what it can, and refuses the rest with a 503 that says when
//! to come back. Any other answer is a fault, and so is a server that ends.
//! The figures it prints are those of the machine, and are held to nothing.

use core::{iter, net::SocketAddr, time::Duration};
use std::{
    io::Read,
    process::{Command, Output},
    thread::{self, ScopedJoinHandle},
    time::Instant,
};

use crate::{
    Run,
    audit::{self, Findings},
    local::{Process, Spawn},
    platform, value,
};

/// Every native tile of the photograph, 48 of them, as `curl` writes a
/// range of URLs. It asks for them in turn on one connection.
const TILES: &str = "iiif/3/jpeg_tiff_ycbcr420.tif/\
                     [0-1792:256],[0-1280:256],256,256/max/0/default.jpg";

/// How many clients ask at once in the first run.
const CLIENTS: usize = 64;

/// How many requests may wait for a worker: the server's own default.
const QUEUE: usize = 64;

/// How long the clients go on asking, in each run.
const SPAN: Duration = Duration::from_secs(20);

/// How many seconds one answer may take.
const LONGEST: &str = "30";

/// The pause between two looks at the server's memory.
const PAUSE: Duration = Duration::from_millis(100);

/// What runs a command for many clients at once.
type SharedRun<'run> = &'run (dyn Fn(&mut Command) -> Result<Output, String> + Sync);

/// One answer of the server.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Answer {
    /// A 200, after so long.
    Served(Duration),
    /// A 503 with `Retry-After`.
    Refused,
    /// Any other, in words.
    Fault(String),
}

/// One run of clients.
#[derive(Debug, PartialEq, Eq)]
struct Load {
    /// How many asked at once.
    clients: usize,
    /// How long they asked.
    taken: Duration,
    /// What they were answered, in order: the fastest first.
    answers: Vec<Answer>,
    /// The most memory the server held, in KiB.
    peak: u64,
}

/// Load this tree's server with 64 clients, and then with twice as many as
/// its pool admits, and judge every answer.
///
/// # Errors
///
/// The server cannot be built, started or reached, or it ends.
#[inline]
pub fn check<O>(run: SharedRun<'_>, spawn: Spawn<'_, Process, O>) -> Result<Findings, String>
where
    O: Read + Send + 'static,
{
    let workers = thread::available_parallelism()
        .map_err(|err| format!("the number of processors: {err}"))?
        .get();
    let server = audit::serve(
        run,
        spawn,
        &[
            "--workers",
            &workers.to_string(),
            "--queue-depth",
            &QUEUE.to_string(),
        ],
    )?;
    let admitted = workers.saturating_add(QUEUE);
    let loads = [CLIENTS, admitted.saturating_mul(2)]
        .into_iter()
        .map(|clients| load(run, server.address(), server.process().id(), clients, SPAN))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(findings(&loads))
}

/// A line for each of `loads`, and the faults: every answer but a 200, or a
/// 503 with `Retry-After`.
fn findings(loads: &[Load]) -> Findings {
    Findings::new(
        loads.iter().map(Load::line).collect(),
        loads.iter().flat_map(Load::faults).collect(),
    )
}

impl Load {
    /// The run of `clients`, over `taken`, whose requests were given
    /// `answers`, by a server that held `peak` KiB at most.
    fn new(clients: usize, taken: Duration, mut answers: Vec<Answer>, peak: u64) -> Self {
        answers.sort_unstable();
        Self {
            clients,
            taken,
            answers,
            peak,
        }
    }

    /// What is said of it.
    fn line(&self) -> String {
        let served: Vec<_> = self
            .answers
            .iter()
            .filter_map(|answer| match answer {
                Answer::Served(taken) => Some(taken),
                Answer::Refused | Answer::Fault(_) => None,
            })
            .collect();
        let refused = self
            .answers
            .iter()
            .filter(|answer| **answer == Answer::Refused)
            .count();
        let answered = served.len();
        let rate = u32::try_from(answered)
            .ok()
            .and_then(|count| self.taken.checked_div(count))
            .map_or(0_f64, |each| Duration::from_secs(1).div_duration_f64(each));
        let milliseconds = |at: usize| {
            served.get(at).map_or_else(
                || "no".to_owned(),
                |taken| format!("{:.1}", taken.div_duration_f64(Duration::from_millis(1))),
            )
        };
        format!(
            "{} clients: {answered} served, {rate:.0} a second, median {} ms, slowest 1% from {} \
             ms; {refused} refused with 503; peak memory {} MiB",
            self.clients,
            milliseconds(answered / 2),
            milliseconds(answered.saturating_mul(99) / 100),
            self.peak / 1024,
        )
    }

    /// A line for each kind of answer it should not have been given.
    fn faults(&self) -> Vec<String> {
        self.answers
            .chunk_by(PartialEq::eq)
            .filter_map(|alike| match alike {
                [Answer::Fault(what), ..] => Some(format!(
                    "{} clients: {} answered {what}, expected 200, or 503 with Retry-After",
                    self.clients,
                    alike.len()
                )),
                _ => None,
            })
            .collect()
    }
}

/// Ask `server`, the program `id`, for the tiles from `clients` clients at
/// once until `span` has passed.
///
/// # Errors
///
/// The server ends, or a client cannot ask.
fn load(
    run: SharedRun<'_>,
    server: SocketAddr,
    id: u32,
    clients: usize,
    span: Duration,
) -> Result<Load, String> {
    let started = Instant::now();
    let (answers, peak) = thread::scope(|scope| {
        let asking: Vec<_> = iter::repeat_with(|| scope.spawn(|| ask(run, server, started, span)))
            .take(clients)
            .collect();
        let mut peak = 0;
        loop {
            // Asked after the last answer too: a server that has ended is
            // the reason a client could not ask.
            let done = asking.iter().all(ScopedJoinHandle::is_finished);
            peak = resident(run, id)?.max(peak);
            if done {
                break;
            }
            thread::sleep(PAUSE);
        }
        let mut answers = Vec::new();
        for client in asking {
            answers.extend(client.join().map_err(|_panic| "a client panicked")??);
        }
        Ok::<_, String>((answers, peak))
    })?;
    Ok(Load::new(clients, started.elapsed(), answers, peak))
}

/// Be one client of `server`: ask for every tile, again and again, until
/// `span` has passed since `started`.
///
/// # Errors
///
/// The server cannot be reached.
fn ask(
    run: SharedRun<'_>,
    server: SocketAddr,
    started: Instant,
    span: Duration,
) -> Result<Vec<Answer>, String> {
    let mut answers = Vec::new();
    loop {
        let written = value(
            run,
            Command::new("curl")
                .args(["--silent", "--show-error", "--output", platform::NOWHERE])
                .args(["--max-time", LONGEST, "--write-out"])
                .arg("%{http_code} %{time_total} %header{retry-after}\\n")
                .arg(format!("http://{server}/{TILES}")),
        )?;
        answers.extend(written.lines().map(answer));
        if started.elapsed() >= span {
            return Ok(answers);
        }
    }
}

/// The answer that `line` of what `curl` wrote is.
fn answer(line: &str) -> Answer {
    let mut words = line.split_whitespace();
    let served = |seconds: &str| Duration::try_from_secs_f64(seconds.parse().ok()?).ok();
    match (words.next(), words.next(), words.next()) {
        (Some("200"), Some(seconds), None) => served(seconds).map(Answer::Served),
        (Some("503"), Some(_), Some(_)) => Some(Answer::Refused),
        (Some("503"), Some(_), None) => Some(Answer::Fault("503 without Retry-After".to_owned())),
        (Some(status), ..) => Some(Answer::Fault(status.to_owned())),
        (None, ..) => None,
    }
    .unwrap_or_else(|| Answer::Fault(format!("{line:?}")))
}

/// How much memory the program `id` holds, in KiB.
///
/// # Errors
///
/// It has ended: it then holds none, until its parent waits for it.
fn resident(run: Run<'_>, id: u32) -> Result<u64, String> {
    let held = value(run, &mut platform::resident(id))?;
    match held.parse() {
        Ok(0) => Err("the server ended under load".to_owned()),
        Ok(kibibytes) => Ok(kibibytes),
        Err(err) => Err(format!("its memory: {held:?}: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use core::net::{IpAddr, Ipv4Addr};
    use std::sync::Mutex;

    use super::*;
    use crate::{failed, failure_of, line, local, output, printed};

    /// Where the server of these tests is said to be.
    const SERVER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 40001);

    /// What three clients that ask once make of a server that answers
    /// `answers` and holds `memory`, and what was run.
    fn loaded(answers: &Output, memory: &str) -> (Result<Load, String>, Vec<String>) {
        let ran = Mutex::new(Vec::new());
        let done = load(
            &|command| {
                let asked = line(command);
                let answered = if asked.starts_with("curl ") {
                    answers.clone()
                } else {
                    printed(memory)
                };
                ran.lock().expect("no client panicked").push(asked);
                Ok(answered)
            },
            SERVER,
            7,
            3,
            Duration::ZERO,
        );
        (done, ran.into_inner().expect("no client panicked"))
    }

    /// The findings of one run that was answered `lines`.
    fn judged(lines: &str) -> Findings {
        findings(&[Load::new(
            64,
            Duration::from_secs(2),
            lines.lines().map(answer).collect(),
            20_480,
        )])
    }

    #[test]
    fn answers_of_200_and_503_alone_pass() {
        let found = judged("200 0.004\n503 0.001 2\n200 0.002\n200 0.003\n503 0.001 2");
        assert_eq!(
            found,
            Findings::new(
                vec![
                    "64 clients: 3 served, 2 a second, median 3.0 ms, slowest 1% from 4.0 ms; \
                     2 refused with 503; peak memory 20 MiB"
                        .to_owned()
                ],
                Vec::new()
            )
        );
    }

    #[test]
    fn any_other_answer_is_red() {
        for (given, said) in [
            ("500 0.001", "1 answered 500"),
            ("500 0.001\n500 0.002", "2 answered 500"),
            ("503 0.001", "1 answered 503 without Retry-After"),
            ("000 0.000", "1 answered 000"),
            ("200 soon", "1 answered \"200 soon\""),
            ("", "1 answered \"\""),
        ] {
            assert_eq!(
                judged(&format!("200 0.001\n{given}\n503 0.001 2")),
                Findings::new(
                    vec![
                        "64 clients: 1 served, 0 a second, median 1.0 ms, slowest 1% from 1.0 \
                         ms; 1 refused with 503; peak memory 20 MiB"
                            .to_owned()
                    ],
                    vec![format!(
                        "64 clients: {said}, expected 200, or 503 with Retry-After"
                    )]
                )
            );
        }
    }

    #[test]
    fn a_run_that_was_only_refused_has_no_times() {
        assert_eq!(
            judged("503 0.001 2"),
            Findings::new(
                vec![
                    "64 clients: 0 served, 0 a second, median no ms, slowest 1% from no ms; \
                     1 refused with 503; peak memory 20 MiB"
                        .to_owned()
                ],
                Vec::new()
            )
        );
    }

    #[test]
    fn every_client_asks_for_every_tile_and_the_memory_is_read() {
        let (done, mut ran) = loaded(&printed("200 0.002\n503 0.001 2\n"), " 2048\n");
        let load = done.expect("the server stays up");
        assert_eq!((load.clients, load.peak), (3, 2048));
        let served = || Answer::Served(Duration::from_millis(2));
        assert_eq!(
            load.answers,
            [
                served(),
                served(),
                served(),
                Answer::Refused,
                Answer::Refused,
                Answer::Refused
            ]
        );
        ran.sort();
        let asked = format!(
            "curl --silent --show-error --output {} --max-time 30 --write-out \
             %{{http_code}} %{{time_total}} %header{{retry-after}}\\n \
             http://127.0.0.1:40001/iiif/3/jpeg_tiff_ycbcr420.tif/\
             [0-1792:256],[0-1280:256],256,256/max/0/default.jpg",
            platform::NOWHERE
        );
        let (clients, looks) = ran.split_at(3);
        assert!(clients.iter().all(|client| *client == asked), "{clients:?}");
        assert_eq!(clients.len(), 3);
        assert_ne!(looks.len(), 0);
        assert!(
            looks
                .iter()
                .all(|look| *look == line(&platform::resident(7))),
            "{looks:?}"
        );
    }

    #[test]
    fn a_server_that_ended_is_the_failure_not_what_its_clients_say() {
        let (done, _) = loaded(&failed("curl: (7) refused"), "0");
        assert_eq!(done, Err("the server ended under load".to_owned()));
    }

    #[test]
    fn a_client_that_cannot_ask_is_a_failure() {
        let (done, _) = loaded(&failed("curl: (7) refused"), "2048");
        assert_eq!(done, Err(failure_of("curl", "curl: (7) refused")));
    }

    #[test]
    fn memory_that_is_not_a_number_is_a_failure() {
        let (done, _) = loaded(&printed("200 0.002"), "much");
        assert_eq!(
            done,
            Err("its memory: \"much\": invalid digit found in string".to_owned())
        );
    }

    /// `ps` as it is, on a program that runs and on one that has ended.
    #[test]
    fn a_program_holds_memory_until_it_ends() {
        let (running, _) = local::spawn(Command::new("sleep").arg("30")).expect("sleep starts");
        assert!(resident(&output, running.id()).expect("it runs") > 0);
        let (ended, log) = local::spawn(&mut Command::new("true")).expect("true starts");
        let mut rest = Vec::new();
        { log }.read_to_end(&mut rest).expect("its output ends");
        // Its output ends a moment before it does.
        let after = (0_u8..100).find_map(|_| {
            thread::sleep(Duration::from_millis(10));
            resident(&output, ended.id()).err()
        });
        assert_eq!(after, Some("the server ended under load".to_owned()));
    }
}
