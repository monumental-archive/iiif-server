// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! How long a request takes, from opening the master to the encoded
//! response: `mise run bench`.
//!
//! The cases are those of `speed.toml`, which the scheduled speed check times
//! over HTTP. The masters are files of `tests/fixtures`, whose
//! `PROVENANCE.md` records how each was made.
//!
//! The limits are those of this crate's tests, whose area is twice the
//! server's default: a request for the largest output makes a larger one
//! here than it does there.

#[path = "../tests/support/serving.rs"]
pub mod serving;

use core::error::Error;
use std::{fs, sync::OnceLock};

use iiif_core::{
    codec::{DEFAULT_MAX_DECODE_PIXELS, open_master},
    colour::Engine,
    info::Info,
};
use iiif_harness::{
    cases::{Case, read},
    repository,
};

/// The cases, once `main` has read them.
static CASES: OnceLock<Vec<Case>> = OnceLock::new();

/// Open the case's master and answer its request.
///
/// # Errors
///
/// The master does not open, or the request does not parse, evaluate or
/// execute against it.
// Fifteen samples, as many as the scheduled check takes: the largest outputs
// take up to a second each.
#[divan::bench(args = CASES.get().into_iter().flatten(), sample_count = 15)]
fn serve(case: &Case) -> Result<Vec<u8>, Box<dyn Error>> {
    if case.request == "info.json" {
        let description = open_master(
            serving::fixture(&case.master)?,
            DEFAULT_MAX_DECODE_PIXELS,
            &Engine::default(),
        )?
        .describe();
        let limits = serving::limits().ok_or("a limit is zero")?;
        let id = format!("http://localhost/iiif/3/{}", case.master);
        return Ok(Info::new(id, &description, limits).to_json().into_bytes());
    }
    serving::serve(&case.master, &case.request)
}

/// Serve each case once, then time them all: divan discards what a benchmark
/// returns, so a request that fails would be timed as a fast one.
///
/// # Errors
///
/// `speed.toml` cannot be read, or a case cannot be served.
fn main() -> Result<(), Box<dyn Error>> {
    let cases = read(&fs::read_to_string(repository("speed.toml"))?)?;
    for case in CASES.get_or_init(|| cases) {
        serve(case).map_err(|err| format!("{case}: {err}"))?;
    }
    divan::main();
    Ok(())
}
