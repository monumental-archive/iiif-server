// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The names Windows gives a meaning of its own, which name no master
//! under a local root there.
//!
//! The rule is text alone, so it is compiled and tested on every platform.
//! Elsewhere these are the names of ordinary files, and of ordinary keys
//! in a bucket.

/// Whether Windows gives `segment`, one segment of a path, a meaning of its
/// own.
///
/// It does where the segment names a device, ends in a dot or a space,
/// which Windows drops, or holds a character no file name can. A colon is
/// one of those: it ends the name of a drive, or begins the name of a
/// second stream of the file before it.
#[must_use]
#[inline]
pub fn by_windows(segment: &str) -> bool {
    segment.ends_with(['.', ' '])
        || segment.contains(['<', '>', ':', '"', '|', '?', '*'])
        || names_a_device(segment)
}

/// Whether `segment` names a device, in any case, with or without an
/// extension. The spaces before the extension are no part of the name.
fn names_a_device(segment: &str) -> bool {
    let name = segment
        .split_once('.')
        .map_or(segment, |(name, _)| name)
        .trim_end_matches(' ');
    let is_port = |(kind, number): (&str, &str)| {
        ["COM", "LPT"]
            .iter()
            .any(|port| kind.eq_ignore_ascii_case(port))
            // The superscripts 1, 2 and 3 are digits to Windows.
            && [
                "1", "2", "3", "4", "5", "6", "7", "8", "9", "\u{b9}", "\u{b2}", "\u{b3}",
            ]
            .contains(&number)
    };
    ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
        .iter()
        .any(|device| name.eq_ignore_ascii_case(device))
        || name.split_at_checked(3).is_some_and(is_port)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One name of each kind the rule refuses, and beside it the nearest
    /// lawful one.
    #[test]
    fn a_name_is_reserved_by_its_kind() {
        for (reserved, lawful) in [
            // A device, in any case, with or without an extension.
            ("CON", "CONSOLE"),
            ("prn", "print"),
            ("Aux.tif", "auxiliary.tif"),
            ("NUL", "a.NUL"),
            ("nul.tar.gz", "null.tar.gz"),
            ("NUL .tif", "NUL a.tif"),
            ("CONIN$", "CONIN"),
            ("conout$.tif", "conout$a.tif"),
            // A numbered port, a superscript digit included.
            ("COM1", "COM10"),
            ("com9.tif", "com0.tif"),
            ("LPT1.tif", "LPT.tif"),
            ("lpt9", "lpt99"),
            ("COM\u{b9}", "COM\u{2074}"),
            ("COM\u{b2}.tif", "ABC\u{b2}.tif"),
            ("LPT\u{b3}", "LPTa"),
            // A last dot or space.
            ("a.tif.", ".a.tif"),
            ("a.tif ", " a.tif"),
            // A character no file name holds.
            ("a<b", "a(b"),
            ("a>b", "a)b"),
            ("C:x", "C;x"),
            ("a.tif:stream", "a.tif=stream"),
            ("a\"b", "a'b"),
            ("a|b", "a!b"),
            ("a?.tif", "a.b"),
            ("a*.tif", "a+.tif"),
        ] {
            assert!(by_windows(reserved), "{reserved:?}");
            assert!(!by_windows(lawful), "{lawful:?}");
        }
    }

    #[test]
    fn a_short_name_is_no_port() {
        // The third byte of the second is inside a letter.
        for lawful in ["", "CO", "a\u{e9}\u{e9}1"] {
            assert!(!by_windows(lawful), "{lawful:?}");
        }
    }
}
