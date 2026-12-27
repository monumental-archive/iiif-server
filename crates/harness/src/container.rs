// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! A container of an image, for as long as some work needs it.

use core::{net::SocketAddr, time::Duration};
use std::{ffi::OsString, path::Path, process::Command};

use crate::{Run, health, value};

/// How a server is run from its image.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Service<'service> {
    /// The image.
    pub image: &'service str,
    /// The options of `docker run`, beside those every container needs.
    pub options: &'service [&'service str],
    /// The port it listens on in its container.
    pub port: &'service str,
    /// The command that succeeds in the container once it answers.
    pub probe: &'service [&'service str],
    /// How long it may take to answer.
    pub limit: Duration,
}

/// A container that serves, and is healthy by the server's own word.
#[derive(Debug)]
#[non_exhaustive]
pub struct Serving<'container> {
    /// What Docker calls the container.
    pub id: &'container str,
    /// Where it answers on this machine.
    pub address: SocketAddr,
}

/// Start `image`, one of this server's, serving `images`, do `work` against
/// the container once it answers, and remove it, whatever became of the work.
///
/// `options` are `docker run`'s, beside those every serving container needs.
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
    let service = Service {
        image,
        options,
        port: "6363",
        probe: &["/iiif-server", "healthcheck"],
        limit: health::LIMIT,
    };
    host(run, &service, images, work)
}

/// As [`serve`], for any server that finds its images in `/imageroot`.
///
/// # Errors
///
/// As [`serve`].
pub(crate) fn host<T, W>(
    run: Run<'_>,
    service: &Service<'_>,
    images: &Path,
    work: W,
) -> Result<T, String>
where
    W: FnOnce(&Serving<'_>) -> Result<T, String>,
{
    hold(
        run,
        Command::new("docker").args(run_arguments(service, images)),
        |id| {
            let address = address(run, id, service)?;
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

/// Where a started container of `service` answers, once it does.
///
/// # Errors
///
/// It publishes no address, or it never becomes healthy; its log is then
/// part of the message.
fn address(run: Run<'_>, container: &str, service: &Service<'_>) -> Result<SocketAddr, String> {
    let published = value(
        run,
        Command::new("docker").args(["port", container, service.port]),
    )?;
    let mut probe = Command::new("docker");
    probe.args(["exec", container]).args(service.probe);
    health::wait(run, &mut probe, service.limit).map_err(|failure| {
        let log = value(run, Command::new("docker").args(["logs", container]));
        format!("{failure}\n{}", log.unwrap_or_else(|unread| unread))
    })?;
    published_address(&published)
}

/// The arguments that start `service` with `images` as its image root, on a
/// free port of this machine that Docker picks.
fn run_arguments(service: &Service<'_>, images: &Path) -> Vec<OsString> {
    let mut mount = images.as_os_str().to_owned();
    mount.push(":/imageroot:ro");
    let mut arguments: Vec<OsString> = vec![
        "run".into(),
        "--detach".into(),
        "--publish".into(),
        format!("127.0.0.1::{}", service.port).into(),
        "--volume".into(),
        mount,
    ];
    arguments.extend(service.options.iter().map(OsString::from));
    arguments.push(service.image.into());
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
    use core::cell::RefCell;
    use std::process::Output;

    use super::*;
    use crate::{failed, line, printed};

    /// A server of `options` that is given no time to become healthy.
    const fn service<'service>(options: &'service [&'service str]) -> Service<'service> {
        Service {
            image: "server:local",
            options,
            port: "8182",
            probe: &["/probe", "health"],
            limit: Duration::ZERO,
        }
    }

    #[test]
    fn an_image_serves_the_directory_read_only_on_a_port_docker_picks() {
        assert_eq!(
            run_arguments(&service(&[]), Path::new("/masters")),
            [
                "run",
                "--detach",
                "--publish",
                "127.0.0.1::8182",
                "--volume",
                "/masters:/imageroot:ro",
                "server:local",
            ]
        );
    }

    /// After the image, an option would be the server's argument.
    #[test]
    fn the_options_stand_before_the_image() {
        let arguments = run_arguments(
            &service(&["--read-only", "--cap-drop", "ALL"]),
            Path::new("/masters"),
        );
        assert!(
            arguments.ends_with(&[
                "/masters:/imageroot:ro".into(),
                "--read-only".into(),
                "--cap-drop".into(),
                "ALL".into(),
                "server:local".into(),
            ]),
            "{arguments:?}"
        );
    }

    /// Where the container `c0` answers, by a Docker that answers `probed`
    /// to its probe and `log` when asked for its log.
    fn answers(probed: &Output, log: &Output) -> Result<SocketAddr, String> {
        address(
            &|command| {
                Ok(match line(command).as_str() {
                    "docker port c0 8182" => printed("127.0.0.1:40002\n"),
                    "docker exec c0 /probe health" => probed.clone(),
                    "docker logs c0" => log.clone(),
                    _ => failed("no such command"),
                })
            },
            "c0",
            &service(&[]),
        )
    }

    #[test]
    fn a_healthy_container_answers_where_docker_published_it() {
        assert_eq!(
            answers(&printed(""), &failed("not asked for")),
            Ok(SocketAddr::from(([127, 0, 0, 1], 40002)))
        );
    }

    #[test]
    fn a_container_that_is_never_healthy_is_told_with_its_log() {
        assert_eq!(
            answers(&failed("refused"), &printed("out of memory\n")),
            Err("not healthy after 0 s: refused\nout of memory".to_owned())
        );
        assert_eq!(
            answers(&failed("refused"), &failed("no such container")),
            Err(
                "not healthy after 0 s: refused\ndocker ended with exit status: 1: no such \
                 container"
                    .to_owned()
            )
        );
    }

    /// This server's own image, by its port and its own health check.
    #[test]
    fn this_server_is_served_until_the_work_is_done() {
        let ran = RefCell::new(Vec::new());
        let done = serve(
            &|command| {
                let asked = line(command);
                let answer = printed(match asked.split(' ').nth(1) {
                    Some("run") => "c0",
                    Some("port") => "127.0.0.1:40002",
                    _ => "",
                });
                ran.borrow_mut().push(asked);
                Ok(answer)
            },
            "iiif-server:local",
            &["--read-only"],
            Path::new("/masters"),
            |serving| Ok((serving.id.to_owned(), serving.address.port())),
        );
        assert_eq!(done, Ok(("c0".to_owned(), 40002)));
        assert_eq!(
            ran.into_inner(),
            [
                "docker run --detach --publish 127.0.0.1::6363 --volume \
                 /masters:/imageroot:ro --read-only iiif-server:local",
                "docker port c0 6363",
                "docker exec c0 /iiif-server healthcheck",
                "docker rm --force c0",
            ]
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
