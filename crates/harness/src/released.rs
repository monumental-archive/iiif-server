// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What the release asserts of the server in whatever it publishes, the
//! container image ([`crate::image`]) and the binaries ([`crate::binary`]):
//! its version, and its answers to a client.
//!
//! Not a conformance check: [`crate::validator`] is that, in the gate and
//! in the audit of the published image.

use core::{net::SocketAddr, time::Duration};
use std::process::Command;

use serde_json::{Value, json};

use crate::{Run, platform, value};

/// The master every request asks for, 1024 by 768 pixels.
const MASTER: &str = "iiif/3/rgb_pyramid.tif";

/// How long one answer may take. A server that takes a connection and never
/// answers would hold the check for ever.
pub(crate) const LIMIT: Duration = Duration::from_secs(30);

/// A derivative of this many bytes or fewer holds no real picture.
const SMALLEST_DERIVATIVE: u64 = 1000;

/// Judge what `--version` printed, and return it.
///
/// # Errors
///
/// It is not the server's name and the version of this tree, which is the
/// one a release is of. A build revision may follow.
pub(crate) fn version(printed: String) -> Result<String, String> {
    let expected = concat!("iiif-server ", env!("CARGO_PKG_VERSION"));
    match printed.strip_prefix(expected) {
        Some(after) if after.is_empty() || after.starts_with(' ') => Ok(printed),
        _ => Err(format!(
            "--version printed {printed:?}, expected {expected}"
        )),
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
    get(run, &format!("{server}/healthz"), LIMIT, &[])?;
    information(&get(
        run,
        &format!("{server}/{MASTER}/info.json"),
        LIMIT,
        &[],
    )?)?;
    derivative(&get(
        run,
        &format!("{server}/{MASTER}/full/200,/0/default.jpg"),
        LIMIT,
        &[
            "--output",
            platform::NOWHERE,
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
/// There is no answer within `limit`, or its status is an error.
pub(crate) fn get(
    run: Run<'_>,
    url: &str,
    limit: Duration,
    options: &[&str],
) -> Result<String, String> {
    value(
        run,
        Command::new("curl")
            .args(["--silent", "--show-error", "--fail", "--max-time"])
            .arg(limit.as_secs_f64().to_string())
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
    use std::{net::TcpListener, process::Output};

    use super::*;
    use crate::{failed, failure_of, line, output, printed};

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
    fn the_version_of_this_tree_is_accepted_without_a_revision() {
        let told = concat!("iiif-server ", env!("CARGO_PKG_VERSION"));
        assert_eq!(version(told.to_owned()), Ok(told.to_owned()));
    }

    #[test]
    fn the_version_of_this_tree_is_accepted_with_a_revision() {
        let told = concat!("iiif-server ", env!("CARGO_PKG_VERSION"), " (0123abc)");
        assert_eq!(version(told.to_owned()), Ok(told.to_owned()));
    }

    #[test]
    fn another_version_or_name_is_refused() {
        let tree = env!("CARGO_PKG_VERSION");
        for told in [
            "iiif-server 0.0.0".to_owned(),
            // It only begins with the right one.
            format!("iiif-server {tree}0"),
            format!("iiif-serverless {tree}"),
        ] {
            assert_eq!(
                version(told.clone()),
                Err(format!(
                    "--version printed {told:?}, expected iiif-server {tree}"
                ))
            );
        }
    }

    #[test]
    fn an_unanswered_request_is_refused_with_its_url() {
        assert_eq!(
            refusal("/healthz", &failed("curl: (7) Failed to connect")),
            format!(
                "http://127.0.0.1:62252/healthz: {}",
                failure_of("curl", "curl: (7) Failed to connect")
            )
        );
    }

    /// The system takes the connection for a program that never does.
    #[test]
    fn a_server_that_never_answers_is_refused_with_its_url() {
        let silent = TcpListener::bind("127.0.0.1:0").expect("a free port");
        let address = silent.local_addr().expect("the port is bound");
        let url = format!("http://{address}/healthz");
        let refused =
            get(&output, &url, Duration::from_millis(200), &[]).expect_err("there is no answer");
        let timed_out = format!(
            "{url}: curl ended with {}: curl: (28) ",
            platform::exit_status(28)
        );
        assert!(refused.starts_with(&timed_out), "{refused}");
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
