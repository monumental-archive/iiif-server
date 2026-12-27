// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The rule a local root has on Windows, over whole identifiers. It is about
//! text, so this runs on every platform.

use iiif_core::ident::Identifier;
use iiif_sources::names_a_stream;
use proptest::{collection::vec, prelude::*};

proptest! {
    /// The rule refuses an identifier if, and only if, it holds a colon.
    #[test]
    fn an_identifier_is_refused_for_a_colon(
        segments in vec(prop_oneof!["[^/]{1,8}", "[a-c:. ]{1,4}"], 1..4),
    ) {
        if let Ok(id) = Identifier::from_decoded(segments.join("/")) {
            prop_assert_eq!(
                id.as_path().split('/').any(names_a_stream),
                id.as_path().chars().any(|letter| letter == ':'),
                "{:?}",
                id
            );
        }
    }
}
