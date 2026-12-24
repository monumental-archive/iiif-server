// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What the release asserts about a built container image: it starts,
//! reports its version, serves real pixels, reaches healthy, stops on
//! SIGTERM without being killed, and is as small as the README says.
//!
//! Not a conformance check: [`crate::validator`] is that, in the gate and
//! in the audit of the published image. This is the cheaper check the
//! release runs on each architecture's build, and again on the bytes
//! pulled back from the registry. An image that fails any of it is worse
//! than no image.

use core::time::Duration;
use std::process::Command;

use serde_json::{Value, json};

use crate::{
    Run, bytes,
    container::{self, Serving},
    health, repository, value,
};

/// The options `docs/deployment.md` tells operators to run the image
/// with. If it cannot serve under them, the recipe is a lie.
const HARDENED: [&str; 5] = [
    "--read-only",
    "--cap-drop",
    "ALL",
    "--security-opt",
    "no-new-privileges",
];

/// The master every request asks for, 1024 by 768 pixels.
const MASTER: &str = "iiif/3/rgb_pyramid.tif";

/// How long Docker may take to call the container healthy. Its first
/// probe waits for the interval the image declares.
const HEALTHY_LIMIT: Duration = Duration::from_secs(30);

/// A derivative of this many bytes or fewer holds no real picture.
const SMALLEST_DERIVATIVE: u64 = 1000;

/// The most bytes the image's root filesystem may hold, uncompressed.
///
/// `README.md` and `docs/bench/cantaloupe-eval.md` compare the image with
/// the incumbent's 769 MB. A comparison nothing checks rots: a dependency
/// that links in ten more megabytes would falsify it and turn nothing
/// red.
///
/// The ceiling is loose on purpose. The image is 18.1 MB on amd64 and
/// 15.6 MB on arm64, the same source in different machine code, so 25 MB
/// leaves room for honest growth (a toolchain, another codec) and still
/// catches what would make "one static binary" untrue. It is one number
/// for both architectures, and amd64 is the one that has to fit.
///
/// Raising it is allowed, and raising it silently is not: the same change
/// updates the figures in `README.md`, `docs/deployment.md`,
/// `docs/release-engineering.md` and `docs/bench/cantaloupe-eval.md`.
///
/// The compressed size, which the README also quotes, is about 40% of
/// this one and is not asserted: it depends on the registry's compression
/// and cannot be measured from a local image. This number bounds it.
const CEILING: usize = 25_000_000;

/// Check `image`, and return what was found, a line for each check that
/// has something to tell.
///
/// # Errors
///
/// The first check that does not hold, in words that name it.
#[inline]
pub fn check(run: Run<'_>, image: &str) -> Result<Vec<String>, String> {
    let version = version(value(
        run,
        Command::new("docker").args(["run", "--rm", image, "--version"]),
    )?)?;
    let derivative = container::serve(
        run,
        image,
        &HARDENED,
        &repository("tests/fixtures"),
        |container| serves(run, container),
    )?;
    let size = size(image, exported(run, image)?)?;
    Ok(vec![
        version,
        "serves hardened, reaches healthy and stops on SIGTERM".to_owned(),
        derivative,
        size,
    ])
}

/// Check a started container, up to its stop, and return what the
/// derivative was.
///
/// # Errors
///
/// The first check that does not hold.
fn serves(run: Run<'_>, container: &Serving<'_>) -> Result<String, String> {
    let server = format!("http://{}", container.address);
    get(run, &format!("{server}/healthz"), &[])?;
    information(&get(run, &format!("{server}/{MASTER}/info.json"), &[])?)?;
    let derived = derivative(&get(
        run,
        &format!("{server}/{MASTER}/full/200,/0/default.jpg"),
        &[
            "--output",
            "/dev/null",
            "--write-out",
            "%{http_code}:%{content_type}:%{size_download}",
        ],
    )?)?;
    health::until(HEALTHY_LIMIT, || {
        inspect(run, container.id, "{{.State.Health.Status}}").map(healthy)
    })?;
    value(run, Command::new("docker").args(["stop", container.id]))?;
    stopped(&inspect(run, container.id, "{{.State.ExitCode}}")?)?;
    Ok(derived)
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

/// Read one field of what Docker knows about `container`.
///
/// # Errors
///
/// Docker does not know the container.
fn inspect(run: Run<'_>, container: &str, field: &str) -> Result<String, String> {
    value(
        run,
        Command::new("docker").args(["inspect", "--format", field, container]),
    )
}

/// Measure the root filesystem of `image`, flattened and uncompressed.
///
/// By `docker export` and not by the `Size` of `docker image inspect`,
/// which is the unpacked total under the classic image store and the
/// compressed total under the containerd store, so that it would mean
/// different things on different machines. An export means one thing
/// everywhere. It includes the few kilobytes that creating a container
/// writes (`/proc`, `/sys`, `/etc/mtab`), which is noise here.
///
/// # Errors
///
/// No container can be created from the image, or it cannot be exported.
fn exported(run: Run<'_>, image: &str) -> Result<usize, String> {
    container::hold(run, Command::new("docker").args(["create", image]), |id| {
        Ok(bytes(run, Command::new("docker").args(["export", id]))?.len())
    })
}

/// Judge what `--version` printed, and return it.
///
/// # Errors
///
/// It does not name the server.
fn version(printed: String) -> Result<String, String> {
    if printed.starts_with("iiif-server ") {
        Ok(printed)
    } else {
        Err(format!("--version printed {printed:?}"))
    }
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

/// Judge the status Docker's own probe gives the container.
///
/// # Errors
///
/// It is not healthy; the message is what it is.
fn healthy(status: String) -> Result<(), String> {
    if status == "healthy" {
        Ok(())
    } else {
        Err(status)
    }
}

/// Judge the exit code of a container that was asked to stop.
///
/// Without a SIGTERM handler, a container's first process ignores the
/// signal: `docker stop` waits out its limit and kills it, and the code
/// is 137. A clean end means the requests in flight were finished.
///
/// # Errors
///
/// It is not 0.
fn stopped(code: &str) -> Result<(), String> {
    if code == "0" {
        Ok(())
    } else {
        Err(format!(
            "docker stop: the container exited {code} (137 means it was killed, not stopped)"
        ))
    }
}

/// Judge the bytes of an exported filesystem against [`CEILING`], and say
/// how many there are.
///
/// # Errors
///
/// There are none, or more than the ceiling; the message then says what
/// to do about it.
fn size(image: &str, exported: usize) -> Result<String, String> {
    match exported {
        0 => Err("the exported filesystem is empty".to_owned()),
        1..=CEILING => Ok(format!(
            "size: {exported} bytes uncompressed, of {CEILING} allowed"
        )),
        _ => Err(format!(
            "size: {exported} bytes uncompressed, over the ceiling of {CEILING}. \
             `docker history {image}` shows which layer grew. If the growth is intended, raise \
             CEILING in crates/harness/src/image.rs and update every figure its comment names, \
             in the same change"
        )),
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::missing_panics_doc,
        reason = "a test's panic is its failure signal"
    )]

    use core::cell::RefCell;
    use std::process::Output;

    use super::*;
    use crate::{failed, line, printed};

    /// The master's `info.json`, as the image built from this tree
    /// answered on 2026-12-23.
    const INFO: &str = r#"{"@context":"http://iiif.io/api/image/3/context.json","id":"http://127.0.0.1:55798/iiif/3/rgb_pyramid.tif","type":"ImageService3","protocol":"http://iiif.io/api/image","profile":"level2","width":1024,"height":768,"maxWidth":8192,"maxHeight":8192,"maxArea":33554432,"sizes":[{"width":256,"height":192},{"width":512,"height":384},{"width":1024,"height":768}],"tiles":[{"width":256,"scaleFactors":[1,2,4]}],"extraQualities":["color","gray","bitonal"],"extraFormats":["gif","jp2","pdf","tif","webp"],"extraFeatures":["mirroring","regionSquare","rotationArbitrary","sizeByConfinedWh","sizeByDistortedWh","sizeByWh","sizeUpscaling"]}"#;

    /// What an image that passes answers to the command `asked`, as Docker
    /// 29 and curl 8 printed it on 2026-12-23.
    fn passing(asked: &str) -> Output {
        let last = asked.rsplit(['/', ' ']).next();
        match (asked, last) {
            ("docker run --rm image --version", _) => printed("iiif-server 0.3.3\n"),
            ("docker create image", _) => printed("c1\n"),
            ("docker export c1", _) => printed("a filesystem"),
            ("docker port c0 6363", _) => printed("127.0.0.1:62252\n"),
            ("docker inspect --format {{.State.Health.Status}} c0", _) => printed("healthy\n"),
            ("docker inspect --format {{.State.ExitCode}} c0", _) => printed("0\n"),
            (_, Some("info.json")) => printed(INFO),
            (_, Some("default.jpg")) => printed("200:image/jpeg:6587"),
            (_, Some("healthz")) => printed("ok"),
            _ => printed("c0\n"),
        }
    }

    /// Why an image is refused that passes but for the one command that
    /// holds `changed`, which answers `answer`.
    fn refusal(changed: &str, answer: &Output) -> String {
        check(
            &|command| {
                let asked = line(command);
                Ok(if asked.contains(changed) {
                    answer.clone()
                } else {
                    passing(&asked)
                })
            },
            "image",
        )
        .expect_err("the changed answer is refused")
    }

    #[test]
    fn every_check_is_made_and_every_container_removed() {
        let ran = RefCell::new(Vec::new());
        let found = check(
            &|command| {
                let asked = line(command);
                let answer = passing(&asked);
                ran.borrow_mut().push(asked);
                Ok(answer)
            },
            "image",
        );
        assert_eq!(
            found,
            Ok(vec![
                "iiif-server 0.3.3".to_owned(),
                "serves hardened, reaches healthy and stops on SIGTERM".to_owned(),
                "derivative: 200 image/jpeg, 6587 bytes".to_owned(),
                "size: 12 bytes uncompressed, of 25000000 allowed".to_owned(),
            ])
        );
        let started = format!(
            "docker run --detach --publish 127.0.0.1::6363 --volume {}:/imageroot:ro --read-only \
             --cap-drop ALL --security-opt no-new-privileges image",
            repository("tests/fixtures").display()
        );
        assert_eq!(
            ran.into_inner(),
            [
                "docker run --rm image --version",
                &started,
                "docker port c0 6363",
                "docker exec c0 /iiif-server healthcheck",
                "curl --silent --show-error --fail http://127.0.0.1:62252/healthz",
                "curl --silent --show-error --fail \
                 http://127.0.0.1:62252/iiif/3/rgb_pyramid.tif/info.json",
                "curl --silent --show-error --fail --output /dev/null --write-out \
                 %{http_code}:%{content_type}:%{size_download} \
                 http://127.0.0.1:62252/iiif/3/rgb_pyramid.tif/full/200,/0/default.jpg",
                "docker inspect --format {{.State.Health.Status}} c0",
                "docker stop c0",
                "docker inspect --format {{.State.ExitCode}} c0",
                "docker rm --force c0",
                "docker create image",
                "docker export c1",
                "docker rm --force c1",
            ]
        );
    }

    #[test]
    fn output_that_does_not_name_the_server_is_refused() {
        assert_eq!(
            refusal("--version", &printed("iiif-serverless 1.0\n")),
            "--version printed \"iiif-serverless 1.0\""
        );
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

    #[test]
    fn a_container_docker_does_not_call_healthy_is_told_as_it_is() {
        assert_eq!(healthy("healthy".to_owned()), Ok(()));
        for status in ["starting", "unhealthy"] {
            assert_eq!(healthy(status.to_owned()), Err(status.to_owned()));
        }
    }

    #[test]
    fn a_container_that_had_to_be_killed_is_refused() {
        assert_eq!(
            refusal("ExitCode", &printed("137\n")),
            "docker stop: the container exited 137 (137 means it was killed, not stopped)"
        );
    }

    #[test]
    fn an_image_up_to_the_ceiling_is_accepted() {
        for exported in [CEILING - 1, CEILING] {
            assert_eq!(
                size("image", exported),
                Ok(format!(
                    "size: {exported} bytes uncompressed, of 25000000 allowed"
                ))
            );
        }
    }

    #[test]
    fn image_over_ceiling_is_refused() {
        assert_eq!(
            size("image", CEILING + 1),
            Err(
                "size: 25000001 bytes uncompressed, over the ceiling of 25000000. `docker history \
                 image` shows which layer grew. If the growth is intended, raise CEILING in \
                 crates/harness/src/image.rs and update every figure its comment names, in the \
                 same change"
                    .to_owned()
            )
        );
    }

    #[test]
    fn an_empty_export_is_refused() {
        assert_eq!(
            refusal("docker export", &printed("")),
            "the exported filesystem is empty"
        );
    }
}
