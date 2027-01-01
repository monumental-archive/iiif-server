// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The decoder of PGM and PPM, by what [`master`] does with a master.
#![no_main]

mod master;

use libfuzzer_sys::fuzz_target;

use master::{Target, serve};

fuzz_target!(|data: &[u8]| serve(Target::Pnm, data));
