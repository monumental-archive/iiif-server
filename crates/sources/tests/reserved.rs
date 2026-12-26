// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The rule for a name Windows gives a meaning, over whole identifiers.
//! It is about text, so this runs on every platform.

use iiif_core::ident::Identifier;
use iiif_sources::reserved::by_windows;
use proptest::{collection::vec, prelude::*, sample::select};

/// Every device, one by one.
const DEVICES: [&str; 30] = [
    "CON",
    "PRN",
    "AUX",
    "NUL",
    "CONIN$",
    "CONOUT$",
    "COM1",
    "COM2",
    "COM3",
    "COM4",
    "COM5",
    "COM6",
    "COM7",
    "COM8",
    "COM9",
    "COM\u{b9}",
    "COM\u{b2}",
    "COM\u{b3}",
    "LPT1",
    "LPT2",
    "LPT3",
    "LPT4",
    "LPT5",
    "LPT6",
    "LPT7",
    "LPT8",
    "LPT9",
    "LPT\u{b9}",
    "LPT\u{b2}",
    "LPT\u{b3}",
];

/// Whether `segment` is on the list: a device, alone or before an
/// extension, a last dot or space, or one of seven characters.
fn listed(segment: &str) -> bool {
    let upper = segment.to_ascii_uppercase();
    let device = DEVICES.iter().any(|device| {
        upper.strip_prefix(device).is_some_and(|after| {
            let extension = after.trim_start_matches(' ');
            extension.is_empty() || extension.starts_with('.')
        })
    });
    device
        || matches!(segment.chars().last(), Some('.' | ' '))
        || segment.chars().any(|letter| "<>:\"|?*".contains(letter))
}

/// A segment: any text, text that is mostly what the rule reads, or a
/// device in either case with something after it.
fn segment() -> impl Strategy<Value = String> {
    let device = (select(&DEVICES), any::<bool>(), "[ .]{0,2}[a-z0-9$]{0,3}").prop_map(
        |(name, lower, after)| {
            let written = if lower {
                name.to_ascii_lowercase()
            } else {
                name.to_owned()
            };
            format!("{written}{after}")
        },
    );
    prop_oneof!["[^/]{1,8}", "[a-c<>:\"|?*. ]{1,4}", device]
}

proptest! {
    /// No identifier the rule passes has a segment on the list, and every
    /// identifier with none passes.
    #[test]
    fn the_rule_passes_an_identifier_with_no_listed_segment(segments in vec(segment(), 1..4)) {
        if let Ok(id) = Identifier::from_decoded(segments.join("/")) {
            prop_assert_eq!(
                id.as_path().split('/').any(by_windows),
                id.as_path().split('/').any(listed),
                "{:?}",
                id
            );
        }
    }
}
