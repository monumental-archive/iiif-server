// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What a server replies to one request, and how long it takes.

use core::time::Duration;
use std::process::Command;

use crate::{Run, platform, value};

/// One reply, as `curl` writes it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Reply {
    /// Its status.
    pub status: String,
    /// How many seconds it took, from the start of the connection to the
    /// last byte.
    pub seconds: String,
    /// Its media type, without the parameters.
    pub media: String,
}

impl Reply {
    /// The reply that `written` tells: its status, its time and its
    /// `Content-Type`.
    fn read(written: &str) -> Self {
        let mut words = written.splitn(3, ' ');
        let mut next = || words.next().unwrap_or_default();
        let (status, seconds, content) = (next(), next(), next());
        let media = content.split_once(';').map_or(content, |(media, _)| media);
        Self {
            status: status.to_owned(),
            seconds: seconds.to_owned(),
            media: media.to_owned(),
        }
    }

    /// How long it took, where `curl` wrote a time.
    pub(crate) fn taken(&self) -> Option<Duration> {
        Duration::try_from_secs_f64(self.seconds.parse().ok()?).ok()
    }
}

/// Ask for `url`, with `options` of `curl`, whatever the status.
///
/// # Errors
///
/// There is no reply.
pub(crate) fn to(run: Run<'_>, url: &str, options: &[&str]) -> Result<Reply, String> {
    value(
        run,
        Command::new("curl")
            .args(["--silent", "--show-error", "--output", platform::NOWHERE])
            .args(options)
            .args(["--write-out", "%{http_code} %{time_total} %{content_type}"])
            .arg(url),
    )
    .map(|written| Reply::read(&written))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{failed, failure_of, line, printed};

    #[test]
    fn a_reply_is_its_status_its_time_and_its_media_type() {
        let ms = |count| Some(Duration::from_millis(count));
        for (written, status, media, taken) in [
            ("200 0.004 image/jpeg", "200", "image/jpeg", ms(4)),
            ("200 0.004 a/b;profile=\"c d\"", "200", "a/b", ms(4)),
            ("501 0.004", "501", "", ms(4)),
            ("200 soon image/jpeg", "200", "image/jpeg", None),
            ("200 -1 image/jpeg", "200", "image/jpeg", None),
            ("", "", "", None),
        ] {
            let reply = Reply::read(written);
            assert_eq!(
                (reply.status.as_str(), reply.media.as_str(), reply.taken()),
                (status, media, taken),
                "{written}"
            );
        }
    }

    #[test]
    fn a_request_is_made_with_the_options_and_its_failure_is_curls() {
        let asked = to(
            &|command| Ok(failed(&line(command))),
            "http://x",
            &["--max-time", "300"],
        );
        assert_eq!(
            asked,
            Err(failure_of(
                "curl",
                &format!(
                    "curl --silent --show-error --output {} --max-time 300 --write-out \
                     %{{http_code}} %{{time_total}} %{{content_type}} http://x",
                    platform::NOWHERE
                )
            ))
        );
        let replied = to(&|_| Ok(printed("200 0.5 a/b\n")), "http://x", &[]);
        assert_eq!(replied, Ok(Reply::read("200 0.5 a/b")));
    }
}
