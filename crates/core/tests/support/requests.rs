// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Image requests drawn at random from the whole grammar.

use iiif_core::grammar::{Format, ImageRequest, Quality, Region, Rotation, Size, SizeKind};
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

/// One of [`decimal_f64`] above zero.
fn positive_decimal_f64(int_max: u32) -> impl Strategy<Value = f64> {
    decimal_f64(int_max).prop_filter("must be positive", |value| *value > 0.0_f64)
}

/// A region whose pixel values are at most `most`.
pub(crate) fn region_strategy(most: u32) -> impl Strategy<Value = Region> {
    prop_oneof![
        Just(Region::Full),
        Just(Region::Square),
        (0..=most, 0..=most, 1..=most, 1..=most).prop_map(|(x, y, width, height)| Region::Pixels {
            x,
            y,
            width,
            height
        }),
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

/// A size whose sides are at most `most` pixels.
pub(crate) fn size_strategy(most: u32) -> impl Strategy<Value = Size> {
    let kinds = prop_oneof![
        Just(SizeKind::Max),
        (1..=most).prop_map(SizeKind::Width),
        (1..=most).prop_map(SizeKind::Height),
        positive_decimal_f64(200).prop_map(SizeKind::Percent),
        (1..=most, 1..=most).prop_map(|(width, height)| SizeKind::WidthHeight(width, height)),
        (1..=most, 1..=most).prop_map(|(width, height)| SizeKind::Confined(width, height)),
    ];
    (any::<bool>(), kinds).prop_map(|(upscale, kind)| {
        // pct > 100 is only legal with the `^` flag.
        let enlarges = matches!(kind, SizeKind::Percent(percent) if percent > 100.0_f64);
        Size::new(upscale || enlarges, kind)
    })
}

/// A rotation the grammar accepts, mirrored or not.
pub(crate) fn rotation_strategy() -> impl Strategy<Value = Rotation> {
    (
        any::<bool>(),
        decimal_f64(360).prop_filter("0..=360", |value| *value <= 360.0_f64),
    )
        .prop_map(|(mirror, degrees)| Rotation::new(mirror, degrees))
}

/// Any of the qualities.
pub(crate) fn quality_strategy() -> impl Strategy<Value = Quality> {
    prop_oneof![
        Just(Quality::Default),
        Just(Quality::Color),
        Just(Quality::Gray),
        Just(Quality::Bitonal),
    ]
}

/// Any of the output formats.
pub(crate) fn format_strategy() -> impl Strategy<Value = Format> {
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

/// A request the grammar accepts, whose pixel values are at most `most`.
pub(crate) fn request_strategy(most: u32) -> impl Strategy<Value = ImageRequest> {
    (
        region_strategy(most),
        size_strategy(most),
        rotation_strategy(),
        quality_strategy(),
        format_strategy(),
    )
        .prop_map(|(region, size, rotation, quality, format)| {
            ImageRequest::new(region, size, rotation, quality, format)
        })
}
