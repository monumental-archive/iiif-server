// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! How long an image request takes, from opening the master to the encoded
//! response: `mise run bench`.
//!
//! The cases are those `mise run audit:speed` times over HTTP. The masters
//! are files of `tests/fixtures`, whose `PROVENANCE.md` records how each was
//! made.

#[path = "../tests/support/serving.rs"]
pub mod serving;

use core::error::Error;

use iiif_harness::speed::{CASES, Case};

/// Open the case's master and answer its request.
///
/// # Errors
///
/// The master does not open, or the request does not parse, evaluate or
/// execute against it.
#[divan::bench(args = &CASES)]
fn serve(case: &Case) -> Result<Vec<u8>, Box<dyn Error>> {
    serving::serve(case.master, case.request)
}

/// Serve each case once, then time them all: divan discards what a benchmark
/// returns, so a request that fails would be timed as a fast one.
///
/// # Errors
///
/// A case cannot be served.
fn main() -> Result<(), Box<dyn Error>> {
    for case in &CASES {
        serve(case)?;
    }
    divan::main();
    Ok(())
}
