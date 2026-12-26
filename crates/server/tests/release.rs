// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What the release asserts about a binary, on the built server.

use std::path::Path;

use iiif_harness::{binary, local::spawn, output};

#[test]
fn the_built_server_passes_the_check_of_a_binary() {
    let built = Path::new(env!("CARGO_BIN_EXE_iiif-server"));
    let binaries = built.parent().expect("a binary is in a directory");
    let found = binary::check(&output, &spawn, binaries).expect("every check holds");
    assert_eq!(
        found.last().map(String::as_str),
        Some("stops on SIGTERM with status 0"),
        "{found:?}"
    );
}
