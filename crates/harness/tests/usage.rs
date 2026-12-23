// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Each program refuses a command line that does not name one image.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

use std::process::Command;

use iiif_harness::output;

/// Start `program` on `images`: its exit code, and what it says is wrong.
///
/// # Errors
///
/// The program cannot be started.
fn started(program: &str, images: &[&str]) -> Result<(Option<i32>, String), String> {
    let ran = output(Command::new(program).args(images))?;
    let said = String::from_utf8_lossy(&ran.stderr).into_owned();
    Ok((ran.status.code(), said))
}

#[test]
fn check_image_takes_one_image() {
    for images in [&[][..], &["one", "two"]] {
        assert_eq!(
            started(env!("CARGO_BIN_EXE_check-image"), images),
            Ok((Some(1_i32), "usage: check-image <image-ref>\n".to_owned()))
        );
    }
}

#[test]
fn validate_image_takes_one_image() {
    for images in [&[][..], &["one", "two"]] {
        assert_eq!(
            started(env!("CARGO_BIN_EXE_validate-image"), images),
            Ok((
                Some(1_i32),
                "usage: validate-image <image-ref>\n".to_owned()
            ))
        );
    }
}
