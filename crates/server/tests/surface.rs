// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What a release promises, a line each, in `surface.snapshot.txt`: written
//! here from the definitions the server answers from, and from the
//! `Dockerfile` its image is built from, and never by hand.
//!
//! A line that is changed or lost breaks what somebody relies on, so the next
//! release is a major one. A line that is added breaks nothing.

extern crate alloc;

use alloc::collections::BTreeSet;
use core::iter;
use std::{env, fs, io};

use iiif_core::codec::MasterKind;
use iiif_harness::repository;
use iiif_server::{
    app::{METHODS, Refusal, Resource, Version},
    cli::Verb,
    metrics::Metrics,
};

/// The record, from the root of the repository.
const RECORD: &str = "surface.snapshot.txt";

/// The variable that has the record written, where it is `1`.
const WRITE: &str = "IIIF_WRITE_SURFACE";

/// The instructions that say how a container of the image runs.
const CONTRACT: [&str; 4] = ["ENTRYPOINT", "CMD", "USER", "EXPOSE"];

/// What the last stage of a `dockerfile`, which the image is, has of
/// [`CONTRACT`], a line each.
fn container(dockerfile: &str) -> Vec<String> {
    // An instruction goes on where its line ends with a backslash.
    let whole = dockerfile.replace("\r\n", "\n").replace("\\\n", " ");
    let instructions: Vec<(&str, &str)> = whole
        .lines()
        .filter_map(|line| line.split_once(' '))
        .collect();
    instructions
        .rsplit(|(name, _)| *name == "FROM")
        .next()
        .unwrap_or_default()
        .iter()
        .filter(|(name, _)| CONTRACT.contains(name))
        .map(|(name, value)| format!("container {name} {value}"))
        .collect()
}

/// Everything the server offers that a user relies on, a line each.
///
/// # Errors
///
/// The `Dockerfile` cannot be read.
fn surface() -> io::Result<BTreeSet<String>> {
    let commands = Verb::VARIANTS.iter().flat_map(|verb| {
        verb.names().iter().flat_map(move |name| {
            let flags = verb.flags().iter().map(move |flag| {
                format!(
                    "flag {name} {} variable {} default {}",
                    flag.name(),
                    flag.variable(),
                    flag.default_value()
                )
            });
            iter::once(format!("command {name}")).chain(flags)
        })
    });
    let routes = Resource::ALL.into_iter().flat_map(|resource| {
        METHODS.map(|method| format!("route {method} {}", resource.pattern()))
    });
    let refusals = Refusal::VARIANTS.iter().map(|refusal| {
        let status = refusal.status();
        format!("refusal {refusal} status {}", status.as_str())
    });
    let versions = Version::VARIANTS.iter().flat_map(|version| {
        let api = version.number();
        let capabilities = version.capabilities();
        [
            ("profile", vec![capabilities.level]),
            ("format", capabilities.formats),
            ("quality", capabilities.qualities),
            ("feature", capabilities.features),
        ]
        .into_iter()
        .flat_map(move |(what, names)| {
            names
                .into_iter()
                .map(move |name| format!("api {api} {what} {name}"))
        })
    });
    // What `/metrics` answers says of each metric what it is, once.
    let exposition = Metrics::default().render(0, 0);
    let metrics = exposition
        .lines()
        .filter_map(|line| line.strip_prefix("# TYPE "))
        .map(|metric| format!("metric {metric}"));
    let masters = MasterKind::VARIANTS
        .iter()
        .map(|kind| format!("master {kind}"));
    let dockerfile = fs::read_to_string(repository("Dockerfile"))?;
    Ok(commands
        .chain(routes)
        .chain(refusals)
        .chain(versions)
        .chain(metrics)
        .chain(masters)
        .chain(container(&dockerfile))
        .collect())
}

/// The first line that only one of the two has, and which has it. Both are in
/// order.
fn first_difference(offered: &BTreeSet<String>, recorded: &BTreeSet<String>) -> Option<String> {
    let line = offered.symmetric_difference(recorded).next()?;
    Some(if recorded.contains(line) {
        format!("{RECORD} has a line that the server no longer offers: {line}")
    } else {
        format!("the server offers what {RECORD} has no line for: {line}")
    })
}

/// The text of the record that has these `lines`.
fn written(lines: &BTreeSet<String>) -> String {
    lines.iter().flat_map(|line| [line, "\n"]).collect()
}

/// The record, once it is written where [`WRITE`] asks for that.
///
/// # Errors
///
/// It cannot be written, or cannot be read.
fn record(offered: &BTreeSet<String>) -> io::Result<String> {
    let path = repository(RECORD);
    if env::var_os(WRITE).is_some_and(|value| value == "1") {
        fs::write(&path, written(offered))?;
    }
    // A checkout on Windows may end each line with two characters.
    fs::read_to_string(path).map(|text| text.replace("\r\n", "\n"))
}

#[test]
fn the_surface_is_what_the_record_says() {
    let offered = surface().expect("the Dockerfile is read");
    let text = record(&offered).expect("the record is read");
    let recorded = text.lines().map(str::to_owned).collect();
    assert_eq!(
        first_difference(&offered, &recorded),
        None,
        "{WRITE}=1 writes the record again"
    );
    // In order, and each line once.
    assert_eq!(text, written(&offered));
}

#[test]
fn a_container_runs_as_the_last_stage_says() {
    let dockerfile = "FROM base AS first\nUSER root\nCMD [\"a\"]\n\nFROM scratch\r\n\
                      # USER 1\nUSER 2:2\nHEALTHCHECK --retries=6 \\\n    CMD [\"b\"]\n\
                      CMD [\"c\", \\\r\n\"d\"]\nCOPY e /f\n";
    assert_eq!(
        container(dockerfile),
        ["container USER 2:2", r#"container CMD ["c",  "d"]"#]
    );
}

#[test]
fn the_first_line_that_differs_is_named() {
    let lines = |text: &str| text.split(' ').map(str::to_owned).collect::<BTreeSet<_>>();
    for (offered, recorded, difference) in [
        ("a b", "a b", None),
        (
            "a c",
            "a b c d",
            Some("surface.snapshot.txt has a line that the server no longer offers: b"),
        ),
        (
            "a b c d",
            "a c",
            Some("the server offers what surface.snapshot.txt has no line for: b"),
        ),
    ] {
        assert_eq!(
            first_difference(&lines(offered), &lines(recorded)).as_deref(),
            difference
        );
    }
}
