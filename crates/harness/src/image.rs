// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What the release asserts about a built container image.
//!
//! It starts, is of this tree's version, serves real pixels, reaches
//! healthy, stops on SIGTERM without being killed, and is as small as the
//! README says.
//!
//! The release runs it on each architecture's build, and again on the
//! bytes pulled back from the registry. An image that fails any of it is
//! worse than no image.

use core::time::Duration;
use std::process::Command;

use crate::{
    Run, bytes,
    container::{self, Serving},
    health, released, repository, value,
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

/// How long Docker may take to call the container healthy. Its first
/// probe waits for the interval the image declares.
const HEALTHY_LIMIT: Duration = Duration::from_secs(30);

/// The most bytes the image's root filesystem may hold, uncompressed.
///
/// `README.md` and `docs/bench/cantaloupe-eval.md` compare the image with
/// the incumbent's 769 MB. A comparison nothing checks rots: a dependency
/// that links in ten more megabytes would falsify it and turn nothing
/// red.
///
/// It holds the program, and the licence texts of what is compiled into
/// it. At v0.5.0, which has no such texts, the published image is 22.8 MB
/// on amd64 and 15.3 MB on arm64 (its layers on ghcr.io), the same source
/// in different machine code. The texts are 3.3 MB for either
/// architecture, as the org's release tooling gathers them at the
/// canon's v6.0.1. From the next release the image holds both.
///
/// It is one number for both architectures, and amd64 is the one that has
/// to fit: v0.5.0's image, the texts and 2.2 MB of room, rounded up. A
/// release that grows by more than the room is stopped here, as v0.4.0
/// was.
///
/// Raising it is allowed, and raising it silently is not: the same change
/// updates the figures in `README.md` and its badge (`.badge-states`),
/// `docs/deployment.md`, `docs/release-engineering.md` and
/// `docs/bench/cantaloupe-eval.md`.
///
/// The compressed size, which the README also quotes, was 8.9 MB on amd64
/// and 6.8 MB on arm64 at v0.5.0. It is not asserted: it depends on the
/// registry's compression and cannot be measured from a local image. This
/// number bounds it.
const CEILING: usize = 28_500_000;

/// Check `image`, and return what was found, a line for each check that
/// has something to tell.
///
/// # Errors
///
/// The first check that does not hold, in words that name it.
#[inline]
pub fn check(run: Run<'_>, image: &str) -> Result<Vec<String>, String> {
    let version = released::version(value(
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
    let derived = released::answers(run, container.address)?;
    health::until("healthy", HEALTHY_LIMIT, || {
        inspect(run, container.id, "{{.State.Health.Status}}").map(healthy)
    })?;
    value(run, Command::new("docker").args(["stop", container.id]))?;
    stopped(&inspect(run, container.id, "{{.State.ExitCode}}")?)?;
    Ok(derived)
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
    use core::cell::RefCell;
    use std::process::Output;

    use super::*;
    use crate::{line, platform, printed};

    /// What `--version` prints of an image of this tree.
    const VERSION: &str = concat!("iiif-server ", env!("CARGO_PKG_VERSION"));

    /// What an image that passes answers to the command `asked`, as Docker
    /// 29 printed it on 2026-12-23.
    fn passing(asked: &str) -> Output {
        if let Some(answer) = released::tests::passing(asked) {
            return answer;
        }
        printed(match asked {
            "docker run --rm image --version" => VERSION,
            "docker create image" => "c1\n",
            "docker export c1" => "a filesystem",
            "docker port c0 6363" => "127.0.0.1:62252\n",
            "docker inspect --format {{.State.Health.Status}} c0" => "healthy\n",
            "docker inspect --format {{.State.ExitCode}} c0" => "0\n",
            _ => "c0\n",
        })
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
                VERSION.to_owned(),
                "serves hardened, reaches healthy and stops on SIGTERM".to_owned(),
                "derivative: 200 image/jpeg, 6587 bytes".to_owned(),
                "size: 12 bytes uncompressed, of 28500000 allowed".to_owned(),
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
                "curl --silent --show-error --fail --max-time 30 http://127.0.0.1:62252/healthz",
                "curl --silent --show-error --fail --max-time 30 \
                 http://127.0.0.1:62252/iiif/3/rgb_pyramid.tif/info.json",
                &format!(
                    "curl --silent --show-error --fail --max-time 30 --output {} --write-out \
                     %{{http_code}}:%{{content_type}}:%{{size_download}} \
                     http://127.0.0.1:62252/iiif/3/rgb_pyramid.tif/full/200,/0/default.jpg",
                    platform::NOWHERE
                ),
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
    fn an_image_of_another_version_is_refused() {
        assert_eq!(
            refusal("--version", &printed("iiif-server 0.0.0\n")),
            format!("--version printed \"iiif-server 0.0.0\", expected {VERSION}")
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
                    "size: {exported} bytes uncompressed, of 28500000 allowed"
                ))
            );
        }
    }

    #[test]
    fn image_over_ceiling_is_refused() {
        assert_eq!(
            size("image", CEILING + 1),
            Err(
                "size: 28500001 bytes uncompressed, over the ceiling of 28500000. `docker history \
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
