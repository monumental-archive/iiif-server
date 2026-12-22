// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! A container image serving a directory, for as long as some work needs
//! it.

use core::net::SocketAddr;
use std::{ffi::OsString, path::Path, process::Command};

use crate::{health, value};

/// The port the image listens on.
const PORT: &str = "6363";

/// Start `image` serving `images`, do `work` against the address it
/// answers on, and remove the container, whatever became of the work.
///
/// # Errors
///
/// The container does not start, does not become healthy or cannot be
/// removed, or the work itself fails.
#[inline]
pub fn serve<T, W>(image: &str, images: &Path, work: W) -> Result<T, String>
where
    W: FnOnce(SocketAddr) -> Result<T, String>,
{
    let container = value(Command::new("docker").args(run_arguments(image, images)))?;
    let worked = address(&container).and_then(work);
    value(Command::new("docker").args(["rm", "--force", &container]))?;
    worked
}

/// Where a started container answers, once it does.
///
/// # Errors
///
/// It publishes no address, or it never becomes healthy; its log is then
/// part of the message.
fn address(container: &str) -> Result<SocketAddr, String> {
    let published = value(Command::new("docker").args(["port", container, PORT]))?;
    let mut probe = Command::new("docker");
    probe.args(["exec", container, "/iiif-server", "healthcheck"]);
    health::wait(&mut probe, health::LIMIT).map_err(|failure| {
        let log = value(Command::new("docker").args(["logs", container]));
        format!("{failure}\n{}", log.unwrap_or_else(|unread| unread))
    })?;
    published_address(&published)
}

/// The arguments that start `image` with `images` as its image root, on a
/// free port of this machine that Docker picks.
fn run_arguments(image: &str, images: &Path) -> Vec<OsString> {
    let mut mount = images.as_os_str().to_owned();
    mount.push(":/imageroot:ro");
    vec![
        "run".into(),
        "--detach".into(),
        "--publish".into(),
        format!("127.0.0.1::{PORT}").into(),
        "--volume".into(),
        mount,
        image.into(),
    ]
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

    use super::*;

    #[test]
    fn an_image_serves_the_directory_read_only_on_a_port_docker_picks() {
        assert_eq!(
            run_arguments("iiif-server:local", Path::new("/masters")),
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
}
