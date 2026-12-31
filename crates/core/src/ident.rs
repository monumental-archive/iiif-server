// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Identifier decoding — a named security component.
//!
//! The identifier arrives as one URI path segment, percent-encoded by the
//! client (spec: `/ ? # [ ] @ %` and all non-US-ASCII must be encoded).
//! Rules enforced here, in order:
//!
//! 1. exactly **one** percent-decode pass — the output is never re-decoded;
//! 2. strict encoding: `%` must introduce exactly two hex digits;
//! 3. the decoded bytes must be valid UTF-8 with no control characters;
//! 4. canonical-path traversal rejection: decoded `/` separates subdirectory
//!    segments, and no segment may be empty, `.`, or `..`; absolute paths,
//!    backslashes, and NUL never survive.
//!
//! The result is a relative path safe to join under a source root. On
//! Windows it is once the root has refused a colon, which there names a
//! drive or a stream of a file.

use core::{
    error::Error,
    fmt::{self, Write as _},
    num::NonZeroU32,
};

/// A decoded, traversal-checked identifier. The inner string is a relative
/// path (`a/b/c.tif` style) guaranteed free of `.`/`..`/empty segments,
/// control characters, and backslashes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Identifier(String);

impl Identifier {
    /// Decode a raw (still percent-encoded) identifier path segment.
    ///
    /// # Errors
    ///
    /// Returns an [`IdentifierError`] (HTTP 404) for malformed encodings,
    /// non-UTF-8 or control bytes, backslashes, and any traversal shape.
    #[inline]
    pub fn decode(raw: &str) -> Result<Self, IdentifierError> {
        let bytes = decode_segment(raw).ok_or(IdentifierError::BadEscape)?;
        #[expect(
            clippy::map_err_ignore,
            reason = "the `FromUtf8Error` carries a byte offset into an \
                      ATTACKER-CONTROLLED identifier, and this error is \
                      rendered into an HTTP response. `NotUtf8` is a unit \
                      variant on purpose: the client learns that its \
                      identifier was rejected, not where the server stopped \
                      parsing it."
        )]
        let decoded = String::from_utf8(bytes).map_err(|_| IdentifierError::NotUtf8)?;
        Self::from_decoded(decoded)
    }

    /// The identifier that is `decoded`, text no longer percent-encoded: a
    /// `%` in it is a letter like another.
    ///
    /// # Errors
    ///
    /// Returns an [`IdentifierError`] for no text at all, control
    /// characters, backslashes, and any traversal shape.
    #[inline]
    pub fn from_decoded(decoded: String) -> Result<Self, IdentifierError> {
        if decoded.is_empty() {
            return Err(IdentifierError::Empty);
        }
        if decoded.bytes().any(|byte| byte.is_ascii_control()) {
            return Err(IdentifierError::ControlCharacter);
        }
        // A '\' is never legitimate in an identifier and only exists to
        // confuse path handling downstream.
        if decoded.contains('\\') {
            return Err(IdentifierError::Backslash);
        }
        // An absolute path is one whose first segment is empty.
        if decoded
            .split('/')
            .any(|segment| matches!(segment, "" | "." | ".."))
        {
            return Err(IdentifierError::Traversal);
        }
        Ok(Self(decoded))
    }

    /// The decoded identifier as a root-relative path.
    #[must_use = "this only lends the path: nothing is opened at it"]
    #[inline]
    pub fn as_path(&self) -> &str {
        &self.0
    }

    /// The first segment, and the rest as an identifier of its own; `None`
    /// where there is one segment.
    #[must_use = "the identifier stays whole: its two parts are in the answer alone"]
    #[inline]
    pub fn split_first(&self) -> Option<(&str, Self)> {
        // Every rule is of a segment or of a character, so the rest holds them.
        let (first, rest) = self.0.split_once('/')?;
        Some((first, Self(rest.to_owned())))
    }

    /// What comes before the last segment, as an identifier of its own, and the
    /// number that segment is: a page of a file is named by the file and its
    /// number, from 1, in decimal with no sign and no leading zero. `None`
    /// where there is one segment, or the last is no such number.
    #[must_use = "the identifier stays whole: the file and the page are in the answer alone"]
    #[inline]
    pub fn split_page(&self) -> Option<(Self, NonZeroU32)> {
        // As in `split_first`, what is left holds every rule.
        let (file, last) = self.0.rsplit_once('/')?;
        let page: NonZeroU32 = last.parse().ok()?;
        // The parser takes `+2` and `02` too, and a page has one name.
        (page.to_string() == last).then(|| (Self(file.to_owned()), page))
    }

    /// Re-encode for use in URIs we emit (canonical Link headers, info.json
    /// `id`): percent-encode `%`, the spec's to-encode set, and everything
    /// outside printable US-ASCII.
    #[must_use = "the identifier stays decoded: the encoded text is in the answer alone"]
    #[inline]
    pub fn encoded(&self) -> String {
        fmt::from_fn(|out| {
            for byte in self.0.bytes() {
                if byte.is_ascii_graphic() && !b"/?#[]@%".contains(&byte) {
                    out.write_char(char::from(byte))?;
                } else {
                    write!(out, "%{byte:02X}")?;
                }
            }
            Ok(())
        })
        .to_string()
    }
}

/// The bytes one path segment of an Image API request spells, or `None` where
/// a `%` in it does not introduce two hexadecimal digits.
///
/// The one percent-decoder of the identifier and of all that follows it. It is
/// given a segment and never a path, so a decoded `/` separates nothing, and
/// what it gives is never decoded again.
#[must_use = "the segment stays as it is: its bytes, or that it has none, are in the answer alone"]
#[inline]
pub fn decode_segment(raw: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(raw.len());
    let mut it = raw.bytes();
    while let Some(byte) = it.next() {
        if byte == b'%' {
            let hi = it.next().and_then(hex_val)?;
            let lo = it.next().and_then(hex_val)?;
            // mutants:equivalent replace | with ^: the digits share no bit
            bytes.push((hi << 4_i32) | lo);
        } else {
            bytes.push(byte);
        }
    }
    Some(bytes)
}

/// The numeric value of one ASCII hex digit, or `None` if it is not one.
fn hex_val(byte: u8) -> Option<u8> {
    char::from(byte).to_digit(16)?.try_into().ok()
}

/// Why an identifier was rejected. All variants map to 404 at the HTTP
/// layer (the spec has no finer distinction for bad identifiers, and a 400
/// here would leak which malformed shapes we distinguish).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IdentifierError {
    /// Empty after percent-decoding.
    Empty,
    /// Malformed percent-escape.
    BadEscape,
    /// Percent-decoded bytes are not valid UTF-8.
    NotUtf8,
    /// Contains an ASCII control character.
    ControlCharacter,
    /// Contains a backslash (never a path separator here).
    Backslash,
    /// Contains an empty, `.` or `..` path segment.
    Traversal,
}

impl fmt::Display for IdentifierError {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::Empty => "empty identifier",
            Self::BadEscape => "invalid percent-encoding",
            Self::NotUtf8 => "identifier is not valid UTF-8",
            Self::ControlCharacter => "identifier contains control characters",
            Self::Backslash => "identifier contains a backslash",
            Self::Traversal => "identifier contains path traversal",
        };
        f.write_str(msg)
    }
}

impl Error for IdentifierError {}
