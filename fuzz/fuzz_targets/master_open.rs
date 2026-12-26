// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Every decoder boundary: hostile bytes may be rejected, never panic.
//! Successful opens additionally serve one bounded crop through the full
//! pipeline (decode → resize → encode).
#![no_main]

use core::num::NonZero;
use std::io;

use iiif_core::codec::open_master;
use iiif_core::eval::evaluate;
use iiif_core::grammar::ImageRequest;
use iiif_core::info::Limits;
use iiif_core::pipeline::execute;
use libfuzzer_sys::fuzz_target;

/// Pixel budget for one fuzzed master; the decompression-bomb guard
/// mirrors the server's limits.
const MAX_PIXELS: u64 = 16_000_000;

fuzz_target!(|data: &[u8]| {
    let Ok(mut master) = open_master(io::Cursor::new(data.to_vec())) else {
        return;
    };
    let (width, height) = master.dimensions();
    let area = NonZero::<u64>::from(width).saturating_mul(height.into());
    if area.get() > MAX_PIXELS {
        return;
    }
    drop(master.describe());
    // The request asks for 64 pixels at most; the limits need only let it.
    let limits = Limits::new(width, height, area);
    let Ok(request) = ImageRequest::parse("full/!64,64/90/gray.png") else {
        return;
    };
    if let Ok(plan) = evaluate(&request, width, height, master.layout(), limits) {
        drop(execute(master.as_mut(), &plan));
    }
});
