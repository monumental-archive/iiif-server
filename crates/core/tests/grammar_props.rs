// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Property tests: parse ↔ print round-trips for the whole grammar, plus
//! parser total-safety (never panics on arbitrary input).

use core::num::NonZero;

use iiif_core::{
    eval::evaluate,
    grammar::{Format, ImageRequest, Quality, Region, Rotation, Size, SizeKind},
    image::Layout,
    info::Limits,
};
use proptest::{option, prelude::*};

/// Grammar-representable floats: built from decimal strings so every
/// generated value has an exact spelling the parser accepts.
fn decimal_f64(int_max: u32) -> impl Strategy<Value = f64> {
    (0..=int_max, option::of("[0-9]{1,6}")).prop_filter_map(
        "a decimal parses",
        |(whole, digits)| {
            digits
                .map_or_else(
                    || whole.to_string(),
                    |fraction| format!("{whole}.{fraction}"),
                )
                .parse()
                .ok()
        },
    )
}

fn positive_decimal_f64(int_max: u32) -> impl Strategy<Value = f64> {
    decimal_f64(int_max).prop_filter("must be positive", |value| *value > 0.0_f64)
}

fn region_strategy() -> impl Strategy<Value = Region> {
    prop_oneof![
        Just(Region::Full),
        Just(Region::Square),
        (any::<u32>(), any::<u32>(), 1..=u32::MAX, 1..=u32::MAX).prop_map(
            |(x, y, width, height)| Region::Pixels {
                x,
                y,
                width,
                height
            }
        ),
        (
            decimal_f64(99),
            decimal_f64(99),
            positive_decimal_f64(100),
            positive_decimal_f64(100),
        )
            .prop_map(|(x, y, width, height)| Region::Percent {
                x,
                y,
                width,
                height
            }),
    ]
}

fn size_strategy() -> impl Strategy<Value = Size> {
    let kinds = prop_oneof![
        Just(SizeKind::Max),
        (1..=u32::MAX).prop_map(SizeKind::Width),
        (1..=u32::MAX).prop_map(SizeKind::Height),
        positive_decimal_f64(200).prop_map(SizeKind::Percent),
        (1..=u32::MAX, 1..=u32::MAX)
            .prop_map(|(width, height)| SizeKind::WidthHeight(width, height)),
        (1..=u32::MAX, 1..=u32::MAX).prop_map(|(width, height)| SizeKind::Confined(width, height)),
    ];
    (any::<bool>(), kinds).prop_map(|(upscale, kind)| {
        // pct > 100 is only legal with the `^` flag.
        let enlarges = matches!(kind, SizeKind::Percent(percent) if percent > 100.0_f64);
        Size::new(upscale || enlarges, kind)
    })
}

fn rotation_strategy() -> impl Strategy<Value = Rotation> {
    (
        any::<bool>(),
        decimal_f64(360).prop_filter("0..=360", |value| *value <= 360.0_f64),
    )
        .prop_map(|(mirror, degrees)| Rotation::new(mirror, degrees))
}

fn quality_strategy() -> impl Strategy<Value = Quality> {
    prop_oneof![
        Just(Quality::Default),
        Just(Quality::Color),
        Just(Quality::Gray),
        Just(Quality::Bitonal),
    ]
}

fn format_strategy() -> impl Strategy<Value = Format> {
    prop_oneof![
        Just(Format::Jpg),
        Just(Format::Tif),
        Just(Format::Png),
        Just(Format::Gif),
        Just(Format::Jp2),
        Just(Format::Pdf),
        Just(Format::Webp),
    ]
}

fn request_strategy() -> impl Strategy<Value = ImageRequest> {
    (
        region_strategy(),
        size_strategy(),
        rotation_strategy(),
        quality_strategy(),
        format_strategy(),
    )
        .prop_map(|(region, size, rotation, quality, format)| {
            ImageRequest::new(region, size, rotation, quality, format)
        })
}

fn layout_strategy() -> impl Strategy<Value = Layout> {
    prop_oneof![Just(Layout::Gray8), Just(Layout::Rgb8)]
}

proptest! {
    /// Print then parse is the identity on every valid typed value.
    #[test]
    fn region_roundtrip(region in region_strategy()) {
        prop_assert_eq!(Region::parse(&region.to_string()), Ok(region));
    }

    #[test]
    fn size_roundtrip(size in size_strategy()) {
        prop_assert_eq!(Size::parse(&size.to_string()), Ok(size));
    }

    #[test]
    fn rotation_roundtrip(rotation in rotation_strategy()) {
        prop_assert_eq!(Rotation::parse(&rotation.to_string()), Ok(rotation));
    }

    #[test]
    fn request_roundtrip(request in request_strategy()) {
        prop_assert_eq!(ImageRequest::parse(&request.to_string()), Ok(request));
    }

    /// Printing is idempotent: parse(print(v)) prints identically \u{2014}
    /// i.e. printed forms are already canonical spellings. So is the canonical
    /// path of a request: it is its own, on a master of either layout.
    #[test]
    fn print_is_canonical(request in request_strategy(), layout in layout_strategy()) {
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
