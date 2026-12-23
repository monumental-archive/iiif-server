// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The source-read seam — a founding interface (see design spec,
//! Architecture).
//!
//! [`ByteRangeSource`] is the ranged read of a master image, and
//! [`SourceError`] the failure every backend in `iiif-sources` maps to.
//! Decoders are sync and bridge at the boundary.

#![expect(
    clippy::pattern_type_mismatch,
    reason = "these matches use default binding modes on a `&self` receiver, \
          which is the edition-2021/2024 idiom. The fix does not \
          compile as written: `match *self` on these enums gives \
          `error[E0507]: cannot move out of `self` as enum variant `Io` \
          which is behind a shared reference`, because the payloads are \
          not `Copy`. What satisfies the lint is `ref` bindings — the \
          pre-2018 style default binding modes were introduced to \
          remove — so this is a case where conforming would move the \
          code backwards."
)]

use core::{error::Error, fmt, future::Future, pin::Pin};
use std::io;

use bytes::Bytes;

/// Boxed future alias: the trait must be dyn-safe (sources are chosen at
/// runtime), so methods return boxed futures rather than using AFIT.
pub type BoxFuture<'fut, T> = Pin<Box<dyn Future<Output = T> + Send + 'fut>>;

/// A byte-addressable, immutable-for-the-duration source of one master
/// image file.
#[expect(
    clippy::module_name_repetitions,
    reason = "the trait name states the contract — a source served by BYTE \
          RANGE, which is the whole seam. `source::Source` would say \
          nothing, and dropping `Source` would leave `ByteRange`, which \
          names a value type rather than a capability."
)]
pub trait ByteRangeSource: Send + Sync {
    /// Read exactly `len` bytes starting at `offset`. Short reads are
    /// errors: callers always know the byte layout they are asking for.
    fn read_range(&self, offset: u64, len: u64) -> BoxFuture<'_, Result<Bytes, SourceError>>;

    /// Total length of the source in bytes.
    fn length(&self) -> BoxFuture<'_, Result<u64, SourceError>>;
}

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
    /// The requested range extends beyond the end of the source — always a
    /// caller bug or a truncated/changed master, never a client error.
    OutOfRange {
        /// Requested start offset.
        offset: u64,
        /// Requested byte count.
        len: u64,
        /// Actual source length.
        source_len: u64,
    },
    /// Underlying I/O failure.
    Io(io::Error),
}

impl fmt::Display for SourceError {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("source not found"),
            Self::OutOfRange {
                offset,
                len,
                source_len,
            } => write!(
                f,
                "range {offset}+{len} out of bounds for source of {source_len} bytes"
            ),
            Self::Io(err) => write!(f, "source I/O error: {err}"),
        }
    }
}

#[expect(
    clippy::missing_trait_methods,
    reason = "unsatisfiable on stable, measured with rustc rather than argued: \
              `provide` is E0658 `error_generic_member_access`, and \
              `type_id` is E0658 `error_type_id` — \"this is memory-unsafe \
              to override in user code\". `source` is implemented where \
              this type has one; `description` and `cause` are deprecated \
              and are left to the standard library's own implementations."
)]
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
    #![expect(
        clippy::missing_panics_doc,
        reason = "a test's panic is its failure signal"
    )]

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
        let out_of_range = SourceError::OutOfRange {
            offset: 6,
            len: 5,
            source_len: 10,
        };
        for (err, message, cause) in [
            (SourceError::NotFound, "source not found", None),
            (
                out_of_range,
                "range 6+5 out of bounds for source of 10 bytes",
                None,
            ),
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
