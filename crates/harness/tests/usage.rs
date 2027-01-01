// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Each program refuses a command line it does not take: one image, a
//! directory and a target for `check-binary`, or nothing for an audit.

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
fn check_binary_takes_a_directory_and_a_target() {
    for arguments in [&[][..], &["one"], &["one", "two", "three"]] {
        assert_eq!(
            started(env!("CARGO_BIN_EXE_check-binary"), arguments),
            Ok((
                Some(1_i32),
                "usage: check-binary <directory> <target>\n".to_owned()
            ))
        );
    }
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
fn an_audit_takes_no_argument() {
    for (program, said) in [
        (
            env!("CARGO_BIN_EXE_compare-formats"),
            "usage: compare-formats\n",
        ),
        (env!("CARGO_BIN_EXE_load-server"), "usage: load-server\n"),
        (env!("CARGO_BIN_EXE_scoreboard"), "usage: scoreboard\n"),
        #[cfg(feature = "vote")]
        (env!("CARGO_BIN_EXE_bmpsuite"), "usage: bmpsuite\n"),
        #[cfg(feature = "vote")]
        (
            env!("CARGO_BIN_EXE_conformance-webp"),
            "usage: conformance-webp\n",
        ),
        #[cfg(feature = "vote")]
        (
            env!("CARGO_BIN_EXE_jxl-reference"),
            "usage: jxl-reference\n",
        ),
        #[cfg(feature = "vote")]
        (env!("CARGO_BIN_EXE_vote"), "usage: vote\n"),
    ] {
        assert_eq!(
            started(program, &["one"]),
            Ok((Some(1_i32), said.to_owned()))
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
