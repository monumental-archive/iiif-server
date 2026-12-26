// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The requests that are timed: the cases of `speed.toml`.

use core::fmt::{self, Display, Formatter};

use serde::Deserialize;

/// What every `get` starts with: the server's only root, by the current
/// version of the API.
const ENDPOINT: &str = "/iiif/3/";

/// One request on one master.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Case {
    /// The name of its row.
    pub name: String,
    /// A file of `tests/fixtures`.
    pub master: String,
    /// The path of the request, after the identifier.
    pub request: String,
}

impl Display for Case {
    #[inline]
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

/// What is read of `speed.toml`. The rest of it says how the servers are
/// built and started.
#[derive(Deserialize)]
struct Document {
    /// The cases, as they are written.
    case: Vec<Row>,
}

/// A case as it is written.
#[derive(Deserialize)]
struct Row {
    /// The name of its row.
    name: String,
    /// The path of its URL.
    get: String,
}

/// The cases of `document`, the text of a `speed.toml`, in its order.
///
/// # Errors
///
/// It is not TOML, it has no cases, a case has no `name` or no `get`, or a
/// `get` is not a request on a master.
#[inline]
pub fn read(document: &str) -> Result<Vec<Case>, String> {
    let written: Document = toml::from_str(document).map_err(|err| format!("speed.toml: {err}"))?;
    written
        .case
        .into_iter()
        .map(|Row { name, get }| {
            let (master, request) = get
                .strip_prefix(ENDPOINT)
                .and_then(|path| path.split_once('/'))
                .ok_or_else(|| {
                    format!("speed.toml: {name}: {get} is not {ENDPOINT}, a master and a request")
                })?;
            Ok(Case {
                name,
                master: master.to_owned(),
                request: request.to_owned(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_case_is_a_name_a_master_and_a_request() {
        let cases = read(
            r#"
            build = ["cargo", "build"]

            [[case]]
            name = "a tile"
            get = "/iiif/3/a.tif/0,0,256,256/max/0/default.jpg"

            [[case]]
            name = "its description"
            get = "/iiif/3/a.tif/info.json"
            "#,
        );
        let case = |name: &str, request: &str| Case {
            name: name.to_owned(),
            master: "a.tif".to_owned(),
            request: request.to_owned(),
        };
        assert_eq!(
            cases
                .iter()
                .flatten()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["a tile", "its description"]
        );
        assert_eq!(
            cases,
            Ok(vec![
                case("a tile", "0,0,256,256/max/0/default.jpg"),
                case("its description", "info.json"),
            ])
        );
    }

    #[test]
    fn a_get_that_is_no_request_on_a_master_is_refused_by_its_name() {
        for get in ["/healthz", "/iiif/3/a.tif", "/iiif/2/a.tif/info.json"] {
            assert_eq!(
                read(&format!("[[case]]\nname = \"odd\"\nget = \"{get}\"")),
                Err(format!(
                    "speed.toml: odd: {get} is not /iiif/3/, a master and a request"
                ))
            );
        }
    }

    #[test]
    fn a_document_without_its_cases_is_refused() {
        for (document, said) in [
            ("[[case", "speed.toml: TOML parse error"),
            ("build = []", "missing field `case`"),
            ("[[case]]\nname = \"a tile\"", "missing field `get`"),
            (
                "[[case]]\nget = \"/iiif/3/a.tif/x\"",
                "missing field `name`",
            ),
        ] {
            let failure = read(document).expect_err("a part is missing");
            assert!(failure.contains(said), "{failure}");
        }
    }
}
