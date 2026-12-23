// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! A container of an image, for as long as some work needs it.

use core::net::SocketAddr;
use std::{ffi::OsString, path::Path, process::Command};

use crate::{Run, health, value};

/// The port the image listens on.
const PORT: &str = "6363";

/// A container that serves, and is healthy by the server's own word.
#[derive(Debug)]
#[non_exhaustive]
pub struct Serving<'container> {
    /// What Docker calls the container.
    pub id: &'container str,
    /// Where it answers on this machine.
    pub address: SocketAddr,
}

/// Start `image` serving `images`, do `work` against the container once
/// it answers, and remove it, whatever became of the work. `options` are
/// `docker run`'s, beside those every serving container needs.
///
/// # Errors
///
/// The container does not start, does not become healthy or cannot be
/// removed, or the work itself fails.
#[inline]
pub fn serve<T, W>(
    run: Run<'_>,
    image: &str,
    options: &[&str],
    images: &Path,
    work: W,
) -> Result<T, String>
where
    W: FnOnce(&Serving<'_>) -> Result<T, String>,
{
    hold(
        run,
        Command::new("docker").args(run_arguments(image, options, images)),
        |id| {
            let address = address(run, id)?;
            work(&Serving { id, address })
        },
    )
}

/// Make a container with `make`, which prints its id, do `work` with it,
/// and remove it, whatever became of the work.
///
/// # Errors
///
/// The container cannot be made or removed, or the work fails. When the
/// work and the removal both fail, the message is the work's.
pub(crate) fn hold<T, W>(run: Run<'_>, make: &mut Command, work: W) -> Result<T, String>
where
    W: FnOnce(&str) -> Result<T, String>,
{
    let id = value(run, make)?;
    let worked = work(&id);
    let removed = value(run, Command::new("docker").args(["rm", "--force", &id]));
    let done = worked?;
    removed?;
    Ok(done)
}

/// Where a started container answers, once it does.
///
/// # Errors
///
/// It publishes no address, or it never becomes healthy; its log is then
/// part of the message.
fn address(run: Run<'_>, container: &str) -> Result<SocketAddr, String> {
    let published = value(run, Command::new("docker").args(["port", container, PORT]))?;
    let mut probe = Command::new("docker");
    probe.args(["exec", container, "/iiif-server", "healthcheck"]);
    health::wait(run, &mut probe, health::LIMIT).map_err(|failure| {
        let log = value(run, Command::new("docker").args(["logs", container]));
        format!("{failure}\n{}", log.unwrap_or_else(|unread| unread))
    })?;
    published_address(&published)
}

/// The arguments that start `image` with `images` as its image root, on a
/// free port of this machine that Docker picks.
fn run_arguments(image: &str, options: &[&str], images: &Path) -> Vec<OsString> {
    let mut mount = images.as_os_str().to_owned();
    mount.push(":/imageroot:ro");
    let mut arguments: Vec<OsString> = vec![
        "run".into(),
        "--detach".into(),
        "--publish".into(),
        format!("127.0.0.1::{PORT}").into(),
        "--volume".into(),
        mount,
    ];
    arguments.extend(options.iter().map(OsString::from));
    arguments.push(image.into());
    arguments
}

/// Read the address `docker port` prints.
///
/// # Errors
///
/// It is not one address.
fn published_address(printed: &str) -> Result<SocketAddr, String> {
    printed
        .parse()
        .map_err(|err| format!("docker port printed {printed:?}: {err}"))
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

    #[test]
    fn an_image_serves_the_directory_read_only_on_a_port_docker_picks() {
        assert_eq!(
            run_arguments("iiif-server:local", &[], Path::new("/masters")),
            [
                "run",
                "--detach",
                "--publish",
                "127.0.0.1::6363",
                "--volume",
                "/masters:/imageroot:ro",
                "iiif-server:local",
            ]
        );
    }

    /// After the image, an option would be the server's argument.
    #[test]
    fn the_options_stand_before_the_image() {
        let arguments = run_arguments(
            "iiif-server:local",
            &["--read-only", "--cap-drop", "ALL"],
            Path::new("/masters"),
        );
        assert!(
            arguments.ends_with(&[
                "/masters:/imageroot:ro".into(),
                "--read-only".into(),
                "--cap-drop".into(),
                "ALL".into(),
                "iiif-server:local".into(),
            ]),
            "{arguments:?}"
        );
    }

    /// As Docker 29 printed it on 2026-12-22.
    #[test]
    fn the_published_address_is_read() {
        let address = published_address("127.0.0.1:62252").expect("one address");
        assert_eq!(address, SocketAddr::from(([127, 0, 0, 1], 62252)));
    }

    #[test]
    fn an_unpublished_port_is_refused_with_what_docker_printed() {
        let failure = published_address("").expect_err("there is no address");
        assert_eq!(
            failure,
            "docker port printed \"\": invalid socket address syntax"
        );
    }

    /// Hold the container `c0`, whose removal answers `removal`, for work
    /// that ends as `worked`; what became of it, and the commands run.
    fn held(removal: &Output, worked: Result<u8, String>) -> (Result<u8, String>, Vec<String>) {
        let ran = RefCell::new(Vec::new());
        let done = hold(
            &|command| {
                let asked = line(command);
                let answer = match asked.as_str() {
                    "docker create image" => printed("c0\n"),
                    "docker rm --force c0" => removal.clone(),
                    _ => failed("no such command"),
                };
                ran.borrow_mut().push(asked);
                Ok(answer)
            },
            Command::new("docker").args(["create", "image"]),
            |id| {
                assert_eq!(id, "c0");
                worked
            },
        );
        (done, ran.into_inner())
    }

    #[test]
    fn a_container_is_removed_whatever_became_of_the_work() {
        for worked in [Ok(1), Err("the work's words".to_owned())] {
            let (done, asked) = held(&printed("c0\n"), worked.clone());
            assert_eq!(done, worked);
            assert_eq!(asked, ["docker create image", "docker rm --force c0"]);
        }
    }

    #[test]
    fn a_container_that_cannot_be_removed_is_a_failure() {
        let (done, _) = held(&failed("the daemon is gone"), Ok(1));
        assert_eq!(
            done,
            Err("docker ended with exit status: 1: the daemon is gone".to_owned())
        );
    }

    #[test]
    fn the_failure_of_the_work_is_told_before_that_of_the_removal() {
        let (done, _) = held(
            &failed("the daemon is gone"),
            Err("the work's words".to_owned()),
        );
        assert_eq!(done, Err("the work's words".to_owned()));
    }
}
