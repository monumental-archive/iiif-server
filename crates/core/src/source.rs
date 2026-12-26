// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The source-read seam — a founding interface (see design spec,
//! Architecture).
//!
//! A master image is anything that is `Read + Seek + Send + 'static`: a
//! decoder reads what it needs of one, on a thread that may block, and
//! never learns what holds the bytes. [`SourceError`] is the failure every
//! backend in `iiif-sources` maps to.

use core::{error::Error, fmt};
use std::io;

/// Source-layer failure. `NotFound` maps to HTTP 404; everything else is a
/// 5xx (the master exists but could not be read).
#[derive(Debug)]
#[non_exhaustive]
#[expect(
    clippy::module_name_repetitions,
    reason = "the `<Module>Error` convention, and the alternative is worse here \
          rather than merely different: five modules each own an error \
          type, so renaming them all to `Error` would produce five types \
          of that name that cannot be imported into one scope without \
          aliases at every call site. The path already disambiguates; the \
          name is what appears in a caller's `match`."
)]
pub enum SourceError {
    /// The identifier resolves to nothing in this source.
    NotFound,
    /// Underlying I/O failure.
    Io(io::Error),
}

impl fmt::Display for SourceError {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("source not found"),
            Self::Io(err) => write!(f, "source I/O error: {err}"),
        }
    }
}

impl Error for SourceError {
    #[inline]
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        if let Self::Io(err) = self {
            Some(err)
        } else {
            None
        }
    }
}

impl From<io::Error> for SourceError {
    #[inline]
    fn from(err: io::Error) -> Self {
        if err.kind() == io::ErrorKind::NotFound {
            Self::NotFound
        } else {
            Self::Io(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_is_not_found_and_any_other_failure_is_io() {
        assert!(matches!(
            SourceError::from(io::Error::from(io::ErrorKind::NotFound)),
            SourceError::NotFound
        ));
        assert!(matches!(
            SourceError::from(io::Error::from(io::ErrorKind::PermissionDenied)),
            SourceError::Io(err) if err.kind() == io::ErrorKind::PermissionDenied
        ));
    }

    #[test]
    fn each_failure_says_what_happened_and_names_its_cause() {
        for (err, message, cause) in [
            (SourceError::NotFound, "source not found", None),
            (
                SourceError::Io(io::Error::other("disk gone")),
                "source I/O error: disk gone",
                Some("disk gone"),
            ),
        ] {
            assert_eq!(err.to_string(), message);
            assert_eq!(
                err.source().map(ToString::to_string).as_deref(),
                cause,
                "{message}"
            );
        }
    }
}
