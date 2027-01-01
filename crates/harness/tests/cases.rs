// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Every kind of master the server opens, and every format it writes, is
//! timed: `speed.toml` has a case that asks for it.

extern crate alloc;

use alloc::collections::BTreeMap;
use core::error::Error;
use std::fs::{self, File};

use iiif_core::{
    codec::{DEFAULT_MAX_DECODE_PIXELS, MasterKind, open_master},
    colour::Engine,
    grammar::ImageRequest,
    v2::capabilities,
};
use iiif_harness::{
    cases::{Case, read},
    repository,
};

/// The masters among the fixtures, those of the files that open, and what kind
/// each opens as. A directory among them holds no master.
///
/// # Errors
///
/// A fixture cannot be read, or a master's name is not Unicode.
fn masters() -> Result<BTreeMap<String, MasterKind>, Box<dyn Error>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(repository("tests/fixtures"))? {
        let fixture = entry?;
        if fixture.file_type()?.is_dir() {
            continue;
        }
        if let Ok(master) = open_master(
            File::open(fixture.path())?,
            DEFAULT_MAX_DECODE_PIXELS,
            &Engine::default(),
        ) {
            let name = fixture
                .file_name()
                .into_string()
                .map_err(|name| format!("{}: not Unicode", name.display()))?;
            found.insert(name, master.kind());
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

/// Which kinds of master have none among `masters`, and which of them and of
/// `formats` no case asks for.
fn untimed(
    cases: &[Case],
    masters: &BTreeMap<String, MasterKind>,
    formats: &[&str],
) -> Vec<String> {
    let no_master = MasterKind::VARIANTS
        .iter()
        .filter(|wanted| !masters.values().any(|kind| kind == *wanted))
        .map(|wanted| format!("no fixture is a master of the kind {wanted}"));
    let no_case = MasterKind::VARIANTS
        .iter()
        .filter(|wanted| {
            !cases
                .iter()
                .any(|case| masters.get(&case.master) == Some(*wanted))
        })
        .map(|wanted| format!("no case asks for a master of the kind {wanted}"));
    let no_output = formats
        .iter()
        .filter(|wanted| {
            !cases.iter().any(|case| {
                ImageRequest::parse(&case.request)
                    .is_ok_and(|request| request.format.as_str() == **wanted)
            })
        })
        .map(|wanted| format!("no case asks for {wanted} output"));
    no_master.chain(no_case).chain(no_output).collect()
}

#[test]
fn every_kind_of_master_and_every_format_has_a_case() {
    let cases = cases().expect("the cases are read");
    let masters = masters().expect("the fixtures are read");
    assert_eq!(
        untimed(&cases, &masters, &capabilities().formats),
        Vec::<String>::new()
    );
}

#[test]
fn a_kind_without_a_case_is_named() {
    let masters = masters().expect("the fixtures are read");
    for kind in MasterKind::VARIANTS {
        let mut others = cases().expect("the cases are read");
        others.retain(|case| masters.get(&case.master) != Some(kind));
        // The formats are another test's: one kind has most of their cases.
        assert_eq!(
            untimed(&others, &masters, &[]),
            [format!("no case asks for a master of the kind {kind}")]
        );
    }
}

#[test]
fn a_kind_without_a_master_is_named() {
    let cases = cases().expect("the cases are read");
    for kind in MasterKind::VARIANTS {
        let mut others = masters().expect("the fixtures are read");
        others.retain(|_, other| other != kind);
        assert_eq!(
            untimed(&cases, &others, &[]),
            [
                format!("no fixture is a master of the kind {kind}"),
                format!("no case asks for a master of the kind {kind}"),
            ]
        );
    }
}

#[test]
fn a_format_without_a_case_is_named() {
    let cases = cases().expect("the cases are read");
    let masters = masters().expect("the fixtures are read");
    let formats = [&*capabilities().formats, &["avif"]].concat();
    assert_eq!(
        untimed(&cases, &masters, &formats),
        ["no case asks for avif output"]
    );
}
