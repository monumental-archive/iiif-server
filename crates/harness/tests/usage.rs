// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Each program refuses a command line it does not take: one image, or
//! nothing for `compare-speed`.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

use std::process::Command;

use iiif_harness::output;

/// Start `program` with `arguments`: its exit code, and what it says is wrong.
///
/// # Errors
///
/// The program cannot be started.
fn started(program: &str, arguments: &[&str]) -> Result<(Option<i32>, String), String> {
    let ran = output(Command::new(program).args(arguments))?;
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
fn compare_speed_takes_no_argument() {
    assert_eq!(
        started(env!("CARGO_BIN_EXE_compare-speed"), &["one"]),
        Ok((Some(1_i32), "usage: compare-speed\n".to_owned()))
    );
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
