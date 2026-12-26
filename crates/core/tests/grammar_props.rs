// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Property tests: parse ↔ print round-trips for the whole grammar, plus
//! parser total-safety (never panics on arbitrary input).

#[path = "support/requests.rs"]
pub mod requests;

use core::num::NonZero;

use iiif_core::{
    eval::evaluate,
    grammar::{Format, ImageRequest, Quality, Region, Rotation, Size},
    image::Layout,
    info::Limits,
};
use proptest::prelude::*;

use crate::requests::{region_strategy, request_strategy, rotation_strategy, size_strategy};

fn layout_strategy() -> impl Strategy<Value = Layout> {
    prop_oneof![Just(Layout::Gray8), Just(Layout::Rgb8)]
}

proptest! {
    /// Print then parse is the identity on every valid typed value.
    #[test]
    fn region_roundtrip(region in region_strategy(u32::MAX)) {
        prop_assert_eq!(Region::parse(&region.to_string()), Ok(region));
    }

    #[test]
    fn size_roundtrip(size in size_strategy(u32::MAX)) {
        prop_assert_eq!(Size::parse(&size.to_string()), Ok(size));
    }

    #[test]
    fn rotation_roundtrip(rotation in rotation_strategy()) {
        prop_assert_eq!(Rotation::parse(&rotation.to_string()), Ok(rotation));
    }

    #[test]
    fn request_roundtrip(request in request_strategy(u32::MAX)) {
        prop_assert_eq!(ImageRequest::parse(&request.to_string()), Ok(request));
    }

    /// Printing is idempotent: parse(print(v)) prints identically \u{2014}
    /// i.e. printed forms are already canonical spellings. So is the canonical
    /// path of a request: it is its own, on a master of either layout.
    #[test]
    fn print_is_canonical(
        request in request_strategy(u32::MAX), layout in layout_strategy()
    ) {
        let printed = request.to_string();
        let reparsed = ImageRequest::parse(&printed).expect("a printed request parses");
        prop_assert_eq!(reparsed.to_string(), printed);

        let side = NonZero::<u32>::MAX;
        let limits = Limits::new(side, side, NonZero::<u64>::MAX);
        let canonical = |asked: &ImageRequest| {
            evaluate(asked, side, side, layout, limits).map(|plan| plan.canonical_path())
        };
        if let Ok(path) = canonical(&request) {
            let respelled = ImageRequest::parse(&path).expect("a canonical path parses");
            prop_assert_eq!(canonical(&respelled), Ok(path));
        }
    }

    /// The parser is total: arbitrary bytes never panic it.
    #[test]
    fn parser_never_panics(input in "\\PC*") {
        drop(ImageRequest::parse(&input));
        drop(Region::parse(&input));
        drop(Size::parse(&input));
        drop(Rotation::parse(&input));
        drop(Quality::parse(&input));
        drop(Format::parse(&input));
    }

    /// Parsing accepts leading zeros but prints them away (canonical), and
    /// reparse of the canonical form equals the original parse.
    #[test]
    fn leading_zero_normalization(
        x in 0_u32..1000, y in 0_u32..1000, width in 1_u32..1000, height in 1_u32..1000
    ) {
        let padded = format!("{x:07},{y:07},{width:07},{height:07}");
        let parsed = Region::parse(&padded).expect("a padded region parses");
        let canonical = parsed.to_string();
        prop_assert_eq!(Region::parse(&canonical), Ok(parsed));
        let no_leading_zeros =
            canonical.split(',').all(|part| part == "0" || !part.starts_with('0'));
        prop_assert!(!canonical.contains(",0") || no_leading_zeros);
    }
}
