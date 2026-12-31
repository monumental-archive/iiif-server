// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What holds of the name of a page, whatever the identifier.

use core::num::NonZeroU32;

use iiif_core::ident::Identifier;
use proptest::{collection::vec, prelude::*};

proptest! {
    /// A page number split off and joined again gives the identifier back, and
    /// what it is a page of is an identifier by every rule.
    #[test]
    fn a_page_split_off_and_joined_is_the_identifier(
        file in vec("[a-c0-2.%\\\\ ]{0,3}", 1..4),
        last in "[+0-9]{0,11}|[0-9]{0,2}[a-c.\\\\]?",
    ) {
        let before = file.join("/");
        let text = format!("{before}/{last}");
        let is_refused = Identifier::from_decoded(before.clone()).is_err();
        if let Ok(id) = Identifier::from_decoded(text) {
            prop_assert!(!is_refused, "{id:?} is a page of what is refused");
            if let Some((named, page)) = id.split_page() {
                prop_assert_eq!(format!("{}/{page}", named.as_path()), id.as_path());
                prop_assert_eq!(Identifier::from_decoded(before), Ok(named));
            }
        }
    }

    /// Every page of every identifier has a name, which is split into the two.
    #[test]
    fn every_page_has_a_name(raw in "[a-c0-2.%/ ]{1,12}", page: NonZeroU32) {
        if let Ok(file) = Identifier::from_decoded(raw) {
            let name = format!("{}/{page}", file.as_path());
            let id = Identifier::from_decoded(name).expect("a page's name is an identifier");
            prop_assert_eq!(id.split_page(), Some((file, page)));
        }
    }
}
