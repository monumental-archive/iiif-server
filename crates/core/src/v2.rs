// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Image API 2.1 translation layer.
//!
//! The full 18-feature v2.1 endpoint
//! expressed over the same engine (design spec: `full`↔`max` aliasing,
//! profile-array info.json, `@id` vs `id`, `sizeAboveFull` mapped to the
//! upscale path, `sizeByDistortedWh` as non-aspect `w,h`).
//!
//! v2 requests parse into the same [`ImageRequest`] the engine evaluates;
//! only the size grammar and the document/canonical spellings differ.

use serde_json::json;

use crate::{
    eval::Plan,
    grammar::{
        Component, Format, ImageRequest, ParseError, Quality, Region, Rotation, Size, SizeKind,
    },
    info::{ImageDescription, Limits, PROTOCOL},
};

/// Parse the v2.1 `{region}/{size}/{rotation}/{quality}.{format}` suffix.
///
/// Differences from v3, per the 2.1 spec: `full` (and 2.1's `max`) name
/// the full/maximal size; there is no `^` prefix — `sizeAboveFull` means
/// every numeric form may upscale freely (bounded by the published
/// limits, enforced at evaluation).
///
/// # Errors
///
/// [`ParseError`] (HTTP 400) exactly like the v3 grammar.
#[inline]
pub fn parse_image_request(path: &str) -> Result<ImageRequest, ParseError> {
    let structure = || ParseError {
        component: Component::Structure,
        input: path.to_owned(),
    };
    let mut segments = path.split('/');
    let (region, size, rotation, last) = (
        segments.next().ok_or_else(structure)?,
        segments.next().ok_or_else(structure)?,
        segments.next().ok_or_else(structure)?,
        segments.next().ok_or_else(structure)?,
    );
    if segments.next().is_some() {
        return Err(structure());
    }
    let (quality, format) = last.rsplit_once('.').ok_or_else(structure)?;
    Ok(ImageRequest {
        region: Region::parse(region)?,
        size: parse_size(size)?,
        rotation: Rotation::parse(rotation)?,
        quality: Quality::parse(quality)?,
        format: Format::parse(format)?,
    })
}

/// Parse a v2.1 size parameter into its v3 equivalent.
///
/// `full` and `max` are v3's `max`. Every other form may upscale freely
/// (`sizeAboveFull`), which v3 spells with a `^`; v2.1 has no such prefix,
/// and one in the input is then a second, which v3 refuses.
///
/// # Errors
///
/// [`ParseError`] naming [`Component::Size`] and the size as it was sent,
/// for any form v2.1 does not define.
fn parse_size(input: &str) -> Result<Size, ParseError> {
    if input == "full" || input == "max" {
        return Ok(Size::new(false, SizeKind::Max));
    }
    Size::parse(&format!("^{input}")).map_err(|refusal| ParseError {
        input: input.to_owned(),
        ..refusal
    })
}

/// The v2 canonical request path (§4.7 of the 2.1 spec).
///
/// Region `full` or pixels; size `full` where the result is what `full`
/// gives, `w,` where that names the same height, or `w,h`; rotation and
/// quality as literals.
#[must_use]
#[inline]
pub fn canonical_path(plan: &Plan) -> String {
    let size = if plan.is_max() {
        "full".to_owned()
    } else if plan.keeps_aspect() {
        format!("{},", plan.out_w)
    } else {
        format!("{},{}", plan.out_w, plan.out_h)
    };
    plan.path_with_size(&size)
}

/// The v2 `@context` URI.
pub const CONTEXT: &str = "http://iiif.io/api/image/2/context.json";
/// The v2 level-2 profile document URI.
pub const LEVEL2: &str = "http://iiif.io/api/image/2/level2.json";

/// Named v2.1 features this binary supports beyond level 2, from the
/// official compliance document. Never lies.
pub const SUPPORTS_BEYOND_LEVEL2: &[&str] = &[
    "canonicalLinkHeader",
    "mirroring",
    "profileLinkHeader",
    "regionSquare",
    "rotationArbitrary",
    "sizeAboveFull",
];

/// Output formats, published in the profile — the complete table.
pub const FORMATS: &[&str] = &["gif", "jp2", "jpg", "pdf", "png", "tif", "webp"];
/// Qualities, all four, always.
pub const QUALITIES: &[&str] = &["default", "color", "gray", "bitonal"];

/// Build the v2 Image Information document.
///
/// # Panics
///
/// Panics only if `serde_json` breaks its own contract: the document is
/// a static shape with string keys throughout.
#[must_use]
#[inline]
pub fn info_json(id: &str, image: &ImageDescription, limits: Limits) -> String {
    let published = image.within(limits);
    let mut document = serde_json::Map::from_iter([
        ("@context".to_owned(), json!(CONTEXT)),
        ("@id".to_owned(), json!(id)),
        ("protocol".to_owned(), json!(PROTOCOL)),
        ("width".to_owned(), json!(image.width)),
        ("height".to_owned(), json!(image.height)),
        (
            "profile".to_owned(),
            json!([
                LEVEL2,
                {
                    "formats": FORMATS,
                    "qualities": QUALITIES,
                    "supports": SUPPORTS_BEYOND_LEVEL2,
                    "maxWidth": limits.width(),
                    "maxHeight": limits.height(),
                    "maxArea": limits.area(),
                }
            ]),
        ),
    ]);
    if !published.sizes.is_empty() {
        document.insert("sizes".to_owned(), json!(published.sizes));
    }
    if !published.tiles.is_empty() {
        document.insert("tiles".to_owned(), json!(published.tiles));
    }
    #[expect(
        clippy::expect_used,
        reason = "map-free static shape: to_string cannot fail"
    )]
    serde_json::to_string(&document).expect("static shape")
}

#[cfg(test)]
mod tests {
    use core::{error::Error, num::NonZero};

    use serde_json::Value;

    use super::*;
    use crate::{
        codec::tests::nonzero,
        eval::evaluate,
        info::{SizeEntry, TileSet},
    };

    const EDGE: NonZero<u32> = NonZero::new(4000).expect("not zero");
    const AREA: NonZero<u64> = NonZero::new(16_000_000).expect("not zero");
    const LIMITS: Limits = Limits::new(EDGE, EDGE, AREA);

    /// Parse a request path and evaluate it against an image 1000 × 800.
    ///
    /// # Errors
    ///
    /// The path does not parse, or does not evaluate.
    fn plan(path: &str) -> Result<Plan, Box<dyn Error>> {
        Ok(evaluate(
            &parse_image_request(path)?,
            nonzero(1000),
            nonzero(800),
            LIMITS,
        )?)
    }

    #[test]
    fn full_aliases_max() {
        for path in ["full/full/0/default.jpg", "full/max/0/default.jpg"] {
            assert_eq!(
                parse_image_request(path).map(|parsed| parsed.size.kind),
                Ok(SizeKind::Max),
                "{path}"
            );
        }
    }

    #[test]
    fn size_above_full_upscales_without_caret() {
        for path in [
            "full/1500,/0/default.jpg",
            // pct over 100 is legal in v2.
            "full/pct:150/0/default.jpg",
        ] {
            let plan = plan(path).expect("the request evaluates");
            assert_eq!((plan.out_w.get(), plan.out_h.get()), (1500, 1200), "{path}");
        }
    }

    #[test]
    fn caret_is_not_v2() {
        for (path, size) in [
            ("full/^max/0/default.jpg", "^max"),
            ("full/^150,/0/default.jpg", "^150,"),
        ] {
            let refusal = ParseError {
                component: Component::Size,
                input: size.to_owned(),
            };
            assert_eq!(parse_image_request(path), Err(refusal));
        }
    }

    #[test]
    fn canonical_uses_v2_spellings() {
        for path in [
            "full/400,/0/default.jpg",
            "100,100,300,300/full/90/gray.png",
            "100,100,300,300/300,200/0/default.jpg",
            // As large as the limits allow, and an upscale: not `full`.
            "full/4000,/0/default.jpg",
            "full/full/0/default.jpg",
        ] {
            let plan = plan(path).expect("the request evaluates");
            assert_eq!(canonical_path(&plan), path);
        }
    }

    #[test]
    fn the_canonical_size_is_read_from_the_result() {
        for (size, canonical) in [
            ("1024,", "full"),
            ("512,384", "512,"),
            ("!600,600", "600,"),
            ("512,300", "512,300"),
        ] {
            let parsed = parse_image_request(&format!("full/{size}/0/default.jpg"))
                .expect("the request parses");
            let plan = evaluate(&parsed, nonzero(1024), nonzero(768), LIMITS)
                .expect("the request evaluates");
            assert_eq!(
                canonical_path(&plan),
                format!("full/{canonical}/0/default.jpg"),
                "{size}"
            );
        }
    }

    #[test]
    fn info_document_shape() {
        let description = ImageDescription {
            width: nonzero(1024),
            height: nonzero(768),
            tiles: vec![TileSet {
                width: 256,
                height: None,
                scale_factors: vec![1, 2, 4],
            }],
            sizes: vec![SizeEntry {
                width: 1024,
                height: 768,
            }],
        };
        let json: Value =
            serde_json::from_str(&info_json("https://x/iiif/2/a", &description, LIMITS))
                .expect("info.json is JSON");
        assert_eq!(json.get("@context"), Some(&json!(CONTEXT)));
        assert_eq!(json.get("@id"), Some(&json!("https://x/iiif/2/a")));
        assert_eq!(json.pointer("/profile/0"), Some(&json!(LEVEL2)));
        assert_eq!(json.pointer("/profile/1/qualities/2"), Some(&json!("gray")));
        assert!(
            json.pointer("/profile/1/supports")
                .and_then(Value::as_array)
                .expect("supports is an array")
                .iter()
                .any(|feature| feature == "sizeAboveFull")
        );
        assert_eq!(json.pointer("/tiles/0/width"), Some(&json!(256_i32)));
        assert_eq!(
            json.get("sizes"),
            Some(&json!([{ "width": 1024_i32, "height": 768_i32 }]))
        );
    }

    #[test]
    fn sizes_and_tiles_stay_inside_the_limits() {
        // The limits are 4,000 a side and 16,000,000 pixels in all.
        let description = ImageDescription {
            width: nonzero(8000),
            height: nonzero(8000),
            tiles: vec![TileSet {
                width: 4001,
                height: Some(1),
                scale_factors: vec![1],
            }],
            sizes: [4000, 4001]
                .map(|side| SizeEntry {
                    width: side,
                    height: side,
                })
                .to_vec(),
        };
        let json: Value =
            serde_json::from_str(&info_json("https://x/iiif/2/a", &description, LIMITS))
                .expect("info.json is JSON");
        assert_eq!(json.get("tiles"), None);
        assert_eq!(
            json.get("sizes"),
            Some(&json!([{ "width": 4000_i32, "height": 4000_i32 }]))
        );
    }

    #[test]
    fn info_document_omits_empty_lists() {
        let description = ImageDescription {
            width: nonzero(1024),
            height: nonzero(768),
            tiles: Vec::new(),
            sizes: Vec::new(),
        };
        let json: Value =
            serde_json::from_str(&info_json("https://x/iiif/2/a", &description, LIMITS))
                .expect("info.json is JSON");
        assert_eq!(json.get("tiles"), None);
        assert_eq!(json.get("sizes"), None);
    }
}
