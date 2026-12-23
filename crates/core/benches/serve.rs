// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! How long an image request takes, from opening the master to the encoded
//! response: `mise run bench`.
//!
//! The masters are files of `tests/fixtures`, whose `PROVENANCE.md` records
//! how each was made.

#[path = "../tests/support/serving.rs"]
pub mod serving;

use core::{
    error::Error,
    fmt::{self, Display, Formatter},
};

/// A JPEG-in-TIFF pyramid, 2048×1536.
const TIFF: &str = "jpeg_tiff_ycbcr420.tif";

/// A lossless tiled JPEG 2000 master, 8192×8192.
const JP2: &str = "jp2_lossless.jp2";

/// The requests timed, in the order of their rows.
const CASES: [Case; 5] = [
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

/// One request on one master.
struct Case {
    /// The name of its row.
    label: &'static str,
    /// A file of `tests/fixtures`.
    master: &'static str,
    /// The path of the request, after the identifier.
    request: &'static str,
}

impl Display for Case {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.label)
    }
}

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
