// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The decoder of JPEG 2000: JP2, JPH and both bare codestreams, by what
//! [`serve`] does with a master.
#![no_main]

use iiif_fuzz::{Target, serve};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    serve(Target::Jpeg2000, data);
});
