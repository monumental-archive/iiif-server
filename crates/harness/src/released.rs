// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What the release asserts of the server in whatever it publishes, the
//! container image ([`crate::image`]) and the binaries ([`crate::binary`]):
//! its version, and its answers to a client.
//!
//! Not a conformance check: [`crate::validator`] is that, in the gate and
//! in the audit of the published image.

use core::net::SocketAddr;
use std::process::Command;

use serde_json::{Value, json};

use crate::{Run, value};

/// The master every request asks for, 1024 by 768 pixels.
const MASTER: &str = "iiif/3/rgb_pyramid.tif";

/// A derivative of this many bytes or fewer holds no real picture.
const SMALLEST_DERIVATIVE: u64 = 1000;

/// Judge what `--version` printed, and return it.
///
/// # Errors
///
/// It does not name the server.
pub(crate) fn version(printed: String) -> Result<String, String> {
    if printed.starts_with("iiif-server ") {
        Ok(printed)
    } else {
        Err(format!("--version printed {printed:?}"))
    }
}

/// Judge the line [`version`] accepted against the version of this tree,
/// which is the one a release is of, and return it. A build revision may
/// follow the version.
///
/// # Errors
///
/// It is of another version.
pub(crate) fn of_this_tree(line: String) -> Result<String, String> {
    let expected = concat!("iiif-server ", env!("CARGO_PKG_VERSION"));
    match line.strip_prefix(expected) {
        Some(after) if after.is_empty() || after.starts_with(' ') => Ok(line),
        _ => Err(format!("--version printed {line:?}, expected {expected}")),
    }
}

/// Ask the server at `address` for its health, the master's `info.json`
/// and a derivative, and return what the derivative was.
///
/// # Errors
///
/// The first answer that is not as it should be.
pub(crate) fn answers(run: Run<'_>, address: SocketAddr) -> Result<String, String> {
    let server = format!("http://{address}");
    get(run, &format!("{server}/healthz"), &[])?;
    information(&get(run, &format!("{server}/{MASTER}/info.json"), &[])?)?;
    derivative(&get(
        run,
        &format!("{server}/{MASTER}/full/200,/0/default.jpg"),
        &[
            "--output",
            "/dev/null",
            "--write-out",
            "%{http_code}:%{content_type}:%{size_download}",
        ],
    )?)
}

/// Fetch `url`, and return what `curl` prints with `options`: the body,
/// where they do not say otherwise.
///
/// # Errors
///
/// There is no answer, or its status is an error.
fn get(run: Run<'_>, url: &str, options: &[&str]) -> Result<String, String> {
    value(
        run,
        Command::new("curl")
            .args(["--silent", "--show-error", "--fail"])
            .args(options)
            .arg(url),
    )
    .map_err(|failure| format!("{url}: {failure}"))
}

/// Judge the master's `info.json`.
///
/// # Errors
///
/// It is not JSON, it does not claim level 2, or it does not hold the
/// master's width and height.
fn information(info: &str) -> Result<(), String> {
    let document: Value = serde_json::from_str(info)
        .map_err(|err| format!("info.json is not JSON: {err}: {info}"))?;
    for (field, expected) in [
        ("profile", json!("level2")),
        ("width", json!(1024_u32)),
        ("height", json!(768_u32)),
    ] {
        match document.get(field) {
            Some(found) if *found == expected => {}
            Some(found) => {
                return Err(format!(
                    "info.json: {field} is {found}, expected {expected}: {info}"
                ));
            }
            None => {
                return Err(format!(
                    "info.json has no {field}, expected {expected}: {info}"
                ));
            }
        }
    }
    Ok(())
}

/// Judge the status, type and size of the derivative's answer, and say
/// what they were.
///
/// # Errors
///
/// It is not a JPEG, or it is too small to be a picture.
fn derivative(answer: &str) -> Result<String, String> {
    answer
        .strip_prefix("200:image/jpeg:")
        .and_then(|size| size.parse().ok())
        .filter(|size: &u64| *size > SMALLEST_DERIVATIVE)
        .map(|size| format!("derivative: 200 image/jpeg, {size} bytes"))
        .ok_or_else(|| {
            format!(
                "derivative: {answer}, expected 200:image/jpeg: and more than \
                 {SMALLEST_DERIVATIVE} bytes"
            )
        })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::process::Output;

    use super::*;
    use crate::{failed, line, printed};

    /// The master's `info.json`, as the image built from this tree
    /// answered on 2026-12-23.
    const INFO: &str = r#"{"@context":"http://iiif.io/api/image/3/context.json","id":"http://127.0.0.1:55798/iiif/3/rgb_pyramid.tif","type":"ImageService3","protocol":"http://iiif.io/api/image","profile":"level2","width":1024,"height":768,"maxWidth":8192,"maxHeight":8192,"maxArea":33554432,"sizes":[{"width":256,"height":192},{"width":512,"height":384},{"width":1024,"height":768}],"tiles":[{"width":256,"scaleFactors":[1,2,4]}],"extraQualities":["color","gray","bitonal"],"extraFormats":["gif","jp2","pdf","tif","webp"],"extraFeatures":["mirroring","regionSquare","rotationArbitrary","sizeByConfinedWh","sizeByDistortedWh","sizeByWh","sizeUpscaling"]}"#;

    /// What a server that passes answers to the command `asked`, as curl 8
    /// printed it on 2026-12-23, or nothing where it is no request.
    pub(crate) fn passing(asked: &str) -> Option<Output> {
        if !asked.starts_with("curl ") {
            return None;
        }
        match asked.rsplit('/').next() {
            Some("info.json") => Some(printed(INFO)),
            Some("default.jpg") => Some(printed("200:image/jpeg:6587")),
            Some("healthz") => Some(printed("ok")),
            _ => None,
        }
    }

    /// Why a server is refused that passes but for the one request that
    /// holds `changed`, which is answered by `answer`.
    fn refusal(changed: &str, answer: &Output) -> String {
        answers(
            &|command| {
                let asked = line(command);
                if asked.contains(changed) {
                    Ok(answer.clone())
                } else {
                    passing(&asked).ok_or(asked)
                }
            },
            SocketAddr::from(([127, 0, 0, 1], 62252)),
        )
        .expect_err("the changed answer is refused")
    }

    #[test]
    fn output_that_does_not_name_the_server_is_refused() {
        assert_eq!(
            version("iiif-serverless 1.0".to_owned()),
            Err("--version printed \"iiif-serverless 1.0\"".to_owned())
        );
    }

    #[test]
    fn the_version_of_this_tree_is_accepted_without_a_revision() {
        let told = concat!("iiif-server ", env!("CARGO_PKG_VERSION"));
        assert_eq!(of_this_tree(told.to_owned()), Ok(told.to_owned()));
    }

    #[test]
    fn the_version_of_this_tree_is_accepted_with_a_revision() {
        let told = concat!("iiif-server ", env!("CARGO_PKG_VERSION"), " (0123abc)");
        assert_eq!(of_this_tree(told.to_owned()), Ok(told.to_owned()));
    }

    #[test]
    fn another_version_is_refused() {
        let expected = concat!("iiif-server ", env!("CARGO_PKG_VERSION"));
        // The second only begins with the right one.
        for told in ["iiif-server 0.0.0".to_owned(), format!("{expected}0")] {
            assert_eq!(
                of_this_tree(told.clone()),
                Err(format!("--version printed {told:?}, expected {expected}"))
            );
        }
    }

    #[test]
    fn an_unanswered_request_is_refused_with_its_url() {
        assert_eq!(
            refusal("/healthz", &failed("curl: (7) Failed to connect")),
            "http://127.0.0.1:62252/healthz: curl ended with exit status: 1: curl: (7) Failed to \
             connect"
        );
    }

    #[test]
    fn an_info_json_without_level_2_is_refused() {
        let info = INFO.replace("level2", "level1");
        assert_eq!(
            refusal("info.json", &printed(&info)),
            format!("info.json: profile is \"level1\", expected \"level2\": {info}")
        );
    }

    #[test]
    fn an_info_json_whose_own_width_is_wrong_is_refused() {
        let info = INFO.replacen("\"width\":1024", "\"width\":999", 1);
        assert!(info.contains(r#"{"width":1024,"height":768}]"#), "{info}");
        assert_eq!(
            refusal("info.json", &printed(&info)),
            format!("info.json: width is 999, expected 1024: {info}")
        );
    }

    #[test]
    fn an_info_json_with_another_height_is_refused() {
        let info = INFO.replacen("\"height\":768", "\"height\":999", 1);
        assert!(info.contains(r#"{"width":1024,"height":768}]"#), "{info}");
        assert_eq!(
            refusal("info.json", &printed(&info)),
            format!("info.json: height is 999, expected 768: {info}")
        );
    }

    #[test]
    fn an_info_json_without_a_field_is_refused() {
        for (field, expected) in [
            ("profile", "\"level2\""),
            ("width", "1024"),
            ("height", "768"),
        ] {
            let info = INFO.replacen(&format!("\"{field}\":{expected},"), "", 1);
            assert_eq!(
                refusal("info.json", &printed(&info)),
                format!("info.json has no {field}, expected {expected}: {info}")
            );
        }
    }

    #[test]
    fn an_answer_that_is_not_json_is_refused() {
        assert_eq!(
            refusal("info.json", &printed("<html>")),
            "info.json is not JSON: expected value at line 1 column 1: <html>"
        );
    }

    #[test]
    fn a_derivative_that_is_no_picture_is_refused() {
        for answer in [
            "200:image/png:5000",
            "302:image/jpeg:5000",
            "200:image/jpeg:1000",
            "200:image/jpeg:",
        ] {
            assert_eq!(
                refusal("default.jpg", &printed(answer)),
                format!("derivative: {answer}, expected 200:image/jpeg: and more than 1000 bytes")
            );
        }
        assert_eq!(
            derivative("200:image/jpeg:1001"),
            Ok("derivative: 200 image/jpeg, 1001 bytes".to_owned())
        );
    }
}
