// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Every kind of master the server opens, and every format it writes, is
//! timed: `speed.toml` has a case that asks for it.

extern crate alloc;

use alloc::collections::BTreeSet;
use core::error::Error;
use std::{
    fs::{self, File},
    path::Path,
};

use iiif_core::{codec::open_master, grammar::ImageRequest, v2::FORMATS};
use iiif_harness::{
    cases::{Case, read},
    repository,
};

/// The kind of the master `name`: its extension.
fn kind(name: &str) -> Option<&str> {
    Path::new(name).extension()?.to_str()
}

/// The kinds of master among the fixtures: those of the files that open.
///
/// # Errors
///
/// A fixture cannot be read, or a master has no extension.
fn kinds() -> Result<BTreeSet<String>, Box<dyn Error>> {
    let mut found = BTreeSet::new();
    for entry in fs::read_dir(repository("tests/fixtures"))? {
        let fixture = entry?;
        if open_master(File::open(fixture.path())?).is_ok() {
            let name = fixture.file_name();
            let extension = name
                .to_str()
                .and_then(kind)
                .ok_or_else(|| format!("{}: no extension", name.display()))?;
            found.insert(extension.to_owned());
        }
    }
    Ok(found)
}

/// The cases this repository times.
///
/// # Errors
///
/// `speed.toml` cannot be read, or holds no cases.
fn cases() -> Result<Vec<Case>, Box<dyn Error>> {
    Ok(read(&fs::read_to_string(repository("speed.toml"))?)?)
}

/// Which of `kinds` and of `formats` no case asks for.
fn untimed(cases: &[Case], kinds: &BTreeSet<String>, formats: &[&str]) -> Vec<String> {
    let no_master = kinds
        .iter()
        .filter(|wanted| {
            !cases
                .iter()
                .any(|case| kind(&case.master) == Some(wanted.as_str()))
        })
        .map(|wanted| format!("no case asks for a {wanted} master"));
    let no_output = formats
        .iter()
        .filter(|wanted| {
            !cases.iter().any(|case| {
                ImageRequest::parse(&case.request)
                    .is_ok_and(|request| request.format.as_str() == **wanted)
            })
        })
        .map(|wanted| format!("no case asks for {wanted} output"));
    no_master.chain(no_output).collect()
}

/// Which of the fixtures' kinds, of `more` kinds and of `formats` the cases
/// of this repository leave out.
///
/// # Errors
///
/// As [`kinds`] and [`cases`].
fn left_out(more: &[&str], formats: &[&str]) -> Result<Vec<String>, Box<dyn Error>> {
    let mut wanted = kinds()?;
    wanted.extend(more.iter().map(|&planted| planted.to_owned()));
    Ok(untimed(&cases()?, &wanted, formats))
}

#[test]
fn every_kind_of_master_and_every_format_has_a_case() {
    let missing = left_out(&[], FORMATS).expect("the cases and the fixtures are read");
    assert_eq!(missing, Vec::<String>::new());
}

#[test]
fn a_kind_without_a_case_is_named() {
    let missing = left_out(&["j2c"], FORMATS).expect("the cases and the fixtures are read");
    assert_eq!(missing, ["no case asks for a j2c master"]);
}

#[test]
fn a_format_without_a_case_is_named() {
    let formats = [FORMATS, &["avif"]].concat();
    let missing = left_out(&[], &formats).expect("the cases and the fixtures are read");
    assert_eq!(missing, ["no case asks for avif output"]);
}

/// Without a kind here the first test would hold whatever the cases are.
#[test]
fn the_fixtures_hold_every_container_the_server_opens() {
    let found = kinds().expect("the fixtures are read");
    for container in ["jp2", "jpg", "png", "tif"] {
        assert!(found.contains(container), "{container}: {found:?}");
    }
}
