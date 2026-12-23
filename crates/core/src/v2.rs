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

/// A parsed v2.1 request plus what the v2 canonical form needs to
/// remember about the original size spelling.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Request {
    /// The request mapped onto v3 semantics.
    pub as_v3: ImageRequest,
    /// v2 canonical size is `w,` for aspect-preserving forms, `w,h` for
    /// the distorted form, `full` for the full-size aliases.
    pub aspect_preserved: bool,
    /// Whether the size was a full-size alias (`full`, `max`).
    pub was_full: bool,
}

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
pub fn parse_image_request(path: &str) -> Result<Request, ParseError> {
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
    let (parsed_size, aspect_preserved, was_full) = parse_size(size)?;
    Ok(Request {
        as_v3: ImageRequest {
            region: Region::parse(region)?,
            size: parsed_size,
            rotation: Rotation::parse(rotation)?,
            quality: Quality::parse(quality)?,
            format: Format::parse(format)?,
        },
        aspect_preserved,
        was_full,
    })
}

/// Parse a v2.1 size parameter into its v3 equivalent.
///
/// Returns `(size, aspect_preserved, was_full)` — the two flags record which
/// v2 spelling arrived, because canonical v2 output has to reproduce it.
///
/// # Errors
///
/// [`ParseError`] naming [`Component::Size`] for any form v2.1 does not
/// define, including the v3-only `^` upscale prefix.
fn parse_size(input: &str) -> Result<(Size, bool, bool), ParseError> {
    let err = || ParseError {
        component: Component::Size,
        input: input.to_owned(),
    };
    // v2 has no `^` prefix at all.
    if input.starts_with('^') {
        return Err(err());
    }
    if input == "full" || input == "max" {
        return Ok((
            Size {
                upscale: false,
                kind: SizeKind::Max,
            },
            true,
            true,
        ));
    }
    // Numeric forms: reuse the v3 component grammar, then lift the
    // upscale restriction (`sizeAboveFull`). `pct:n` above 100 must
    // bypass the v3 parse-time cap the same way.
    #[expect(
        clippy::map_err_ignore,
        reason = "the v3 grammar's ParseError names v3 components and v3 \
                  spellings; a v2.1 request must fail with a v2-shaped \
                  error, so the inner one is replaced rather than wrapped \
                  — `err()` is the closure that builds it."
    )]
    let parsed = if let Some(pct) = input.strip_prefix("pct:") {
        let spelled = format!("^pct:{pct}");
        Size::parse(&spelled).map_err(|_| err())?
    } else {
        Size::parse(input).map_err(|_| err())?
    };
    let aspect = !matches!(parsed.kind, SizeKind::WidthHeight(..));
    Ok((
        Size {
            upscale: true,
            kind: parsed.kind,
        },
        aspect,
        false,
    ))
}

/// The v2 canonical request path (§4.7 of the 2.1 spec): region `full` or
/// pixels; size `full`, `w,` (aspect preserved) or `w,h`; rotation and
/// quality as literals.
#[must_use]
#[inline]
pub fn canonical_path(plan: &Plan, v2: &Request) -> String {
    let full_region = plan.is_full_region();
    let region = if full_region {
        "full".to_owned()
    } else {
        format!(
            "{},{},{},{}",
            plan.crop.x, plan.crop.y, plan.crop.width, plan.crop.height
        )
    };
    let size = if v2.was_full && full_region {
        "full".to_owned()
    } else if v2.aspect_preserved {
        format!("{},", plan.out_w)
    } else {
        format!("{},{}", plan.out_w, plan.out_h)
    };
    let rotation = Rotation {
        mirror: plan.mirror,
        degrees: plan.degrees,
    };
    format!(
        "{region}/{size}/{rotation}/{}.{}",
        plan.quality, plan.format
    )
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
                    "maxWidth": limits.width,
                    "maxHeight": limits.height,
                    "maxArea": limits.area,
                }
            ]),
        ),
    ]);
    if !image.sizes.is_empty() {
        document.insert("sizes".to_owned(), json!(image.sizes));
    }
    if !image.tiles.is_empty() {
        document.insert("tiles".to_owned(), json!(image.tiles));
    }
    #[expect(
        clippy::expect_used,
        reason = "map-free static shape: to_string cannot fail"
    )]
    serde_json::to_string(&document).expect("static shape")
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::missing_panics_doc,
        reason = "a test's panic is its failure signal"
    )]

    use core::error::Error;

    use serde_json::Value;

    use super::*;
    use crate::{
        eval::evaluate,
        info::{SizeEntry, TileSet},
    };

    const LIMITS: Limits = Limits {
        width: 4000,
        height: 4000,
        area: 16_000_000,
    };

    /// Parse a request path and evaluate it against an image 1000 × 800.
    ///
    /// # Errors
    ///
    /// The path does not parse, or does not evaluate.
    fn plan(path: &str) -> Result<(Request, Plan), Box<dyn Error>> {
        let parsed = parse_image_request(path)?;
        let plan = evaluate(&parsed.as_v3, 1000, 800, LIMITS)?;
        Ok((parsed, plan))
    }

    #[test]
    fn full_aliases_max() {
        for path in ["full/full/0/default.jpg", "full/max/0/default.jpg"] {
            assert_eq!(
                parse_image_request(path).map(|parsed| parsed.as_v3.size.kind),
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
            let (_, plan) = plan(path).expect("the request evaluates");
            assert_eq!((plan.out_w, plan.out_h), (1500, 1200), "{path}");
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
    fn distorted_wh_is_the_only_non_aspect_form() {
        for (path, preserved) in [
            ("full/300,300/0/default.jpg", false),
            ("full/!300,300/0/default.jpg", true),
        ] {
            assert_eq!(
                parse_image_request(path).map(|parsed| parsed.aspect_preserved),
                Ok(preserved),
                "{path}"
            );
        }
    }

    #[test]
    fn canonical_uses_v2_spellings() {
        for path in [
            "full/400,/0/default.jpg",
            "100,100,300,300/300,300/90/gray.png",
            "full/full/0/default.jpg",
        ] {
            let (parsed, plan) = plan(path).expect("the request evaluates");
            assert_eq!(canonical_path(&plan, &parsed), path);
        }
    }

    #[test]
    fn info_document_shape() {
        let description = ImageDescription {
            width: 1024,
            height: 768,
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
    fn info_document_omits_empty_lists() {
        let description = ImageDescription {
            width: 1024,
            height: 768,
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
