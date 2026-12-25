// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The Image Information document (info.json), Image API 3.0 §5.
//!
//! Capability is baked in, not toggled: the only inputs here are the image
//! itself (dimensions, pyramid structure) and the deployment's numeric
//! limits. Everything else — profile, qualities, formats, features — is a
//! compile-time fact of the binary, identical for every image.

use core::num::NonZero;

use serde::Serialize;

use crate::image::pixel_count;

/// The v3 `@context` URI.
pub const CONTEXT: &str = "http://iiif.io/api/image/3/context.json";
/// The protocol URI, fixed by the spec.
pub const PROTOCOL: &str = "http://iiif.io/api/image";

/// One entry in `sizes`: a complete scaled version of the full image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct SizeEntry {
    /// Scaled full-image width in pixels.
    pub width: u32,
    /// Scaled full-image height in pixels.
    pub height: u32,
}

/// One entry in `tiles`: a tile size plus the scale factors at which that
/// tiling is natively cheap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct TileSet {
    /// Tile width in pixels.
    pub width: u32,
    /// Tile height when it differs from the width.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Scale factors at which this tiling is natively cheap.
    #[serde(rename = "scaleFactors")]
    pub scale_factors: Vec<u32>,
}

/// Deployment-level size limits — the denial-of-service posture. Always
/// published. None is zero: a server with such a limit could answer no
/// image request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Limits {
    /// Maximum output width in pixels.
    width: NonZero<u32>,
    /// Maximum output height in pixels.
    height: NonZero<u32>,
    /// Maximum output area in pixels (width × height).
    area: NonZero<u64>,
}

impl Limits {
    /// The published ceilings a deployment enforces.
    #[inline]
    #[must_use]
    pub const fn new(width: NonZero<u32>, height: NonZero<u32>, area: NonZero<u64>) -> Self {
        Self {
            width,
            height,
            area,
        }
    }

    /// Maximum output width in pixels.
    #[inline]
    #[must_use]
    pub const fn width(self) -> u32 {
        self.width.get()
    }

    /// Maximum output height in pixels.
    #[inline]
    #[must_use]
    pub const fn height(self) -> u32 {
        self.height.get()
    }

    /// Maximum output area in pixels.
    #[inline]
    #[must_use]
    pub const fn area(self) -> u64 {
        self.area.get()
    }

    /// Whether an image `width` × `height` is inside every limit.
    pub(crate) fn admit(self, width: u32, height: u32) -> bool {
        width <= self.width()
            && height <= self.height()
            && pixel_count(width, height) <= self.area()
    }
}

/// Everything the info.json needs about one image.
///
/// Its dimensions and the pyramid structure actually present in the master
/// (used to derive `tiles` and `sizes` so viewers request only
/// natively-cheap tiles).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ImageDescription {
    /// Full-resolution image width in pixels.
    pub width: u32,
    /// Full-resolution image height in pixels.
    pub height: u32,
    /// Tile dimensions and pyramid scale factors derived from the master's
    /// actual structure; empty for untiled sources.
    pub tiles: Vec<TileSet>,
    /// Complete scaled sizes derived from the pyramid levels.
    pub sizes: Vec<SizeEntry>,
}

impl ImageDescription {
    /// The part of the description a server with these `limits` publishes:
    /// no size or tile it would refuse to serve (Image API 3.0 §5.2).
    pub(crate) fn within(&self, limits: Limits) -> Self {
        let mut published = self.clone();
        published
            .sizes
            .retain(|size| limits.admit(size.width, size.height));
        published
            .tiles
            .retain(|tile| limits.admit(tile.width, tile.height.unwrap_or(tile.width)));
        published
    }
}

/// The serialized info.json document.
#[derive(Debug, Clone, Serialize)]
#[non_exhaustive]
#[expect(
    clippy::module_name_repetitions,
    reason = "the info.json document, and `info::Info` is what the IIIF \
          specification calls it. A synonym here would be this crate \
          inventing a name the spec does not use."
)]
pub struct Info {
    /// The Image API 3.0 context URI.
    #[serde(rename = "@context")]
    pub context: &'static str,
    /// The image's canonical base URI.
    pub id: String,
    /// Always `"ImageService3"`.
    #[serde(rename = "type")]
    pub type_: &'static str,
    /// Always the Image API protocol URI.
    pub protocol: &'static str,
    /// Compliance level URI (level 2).
    pub profile: &'static str,
    /// Full-resolution width in pixels.
    pub width: u32,
    /// Full-resolution height in pixels.
    pub height: u32,
    /// Maximum output width the deployment serves.
    #[serde(rename = "maxWidth")]
    pub max_width: u32,
    /// Maximum output height the deployment serves.
    #[serde(rename = "maxHeight")]
    pub max_height: u32,
    /// Maximum output area the deployment serves.
    #[serde(rename = "maxArea")]
    pub max_area: u64,
    /// Complete scaled sizes (from the pyramid), smallest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sizes: Vec<SizeEntry>,
    /// Native tilings and their scale factors.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tiles: Vec<TileSet>,
    /// Qualities supported beyond the level-2 requirement.
    #[serde(rename = "extraQualities")]
    pub extra_qualities: &'static [&'static str],
    /// Formats supported beyond the level-2 requirement.
    #[serde(rename = "extraFormats")]
    pub extra_formats: &'static [&'static str],
    /// Feature names supported beyond the level-2 requirement.
    #[serde(rename = "extraFeatures")]
    pub extra_features: &'static [&'static str],
}

/// Qualities beyond the level-2 requirement that this binary always
/// supports. Level 2 requires `default`, `color` (if the image has color),
/// `gray`, `bitonal`; we publish the full set explicitly.
pub const EXTRA_QUALITIES: &[&str] = &["color", "gray", "bitonal"];

/// Formats beyond the level-2 requirement (`jpg`, `png`) the binary
/// encodes — the complete spec table (webp is lossless-only, the one
/// documented asterisk). Never lies.
pub const EXTRA_FORMATS: &[&str] = &["gif", "jp2", "pdf", "tif", "webp"];

/// Feature names beyond the level-2 set that this binary supports today,
/// from the v3 feature-name table. Grows as milestones land; never lies.
pub const EXTRA_FEATURES: &[&str] = &[
    "canonicalLinkHeader",
    "mirroring",
    "profileLinkHeader",
    "regionSquare",
    "rotationArbitrary",
    "sizeByConfinedWh",
    "sizeByWh",
    "sizeUpscaling",
];

impl Info {
    /// Assemble the document for one image. `id` is the full base URI of
    /// the image (scheme, server, prefix, identifier — no trailing slash).
    #[must_use]
    #[inline]
    pub fn new(id: String, image: &ImageDescription, limits: Limits) -> Self {
        let ImageDescription {
            width,
            height,
            tiles,
            sizes,
        } = image.within(limits);
        Self {
            context: CONTEXT,
            id,
            type_: "ImageService3",
            protocol: PROTOCOL,
            profile: "level2",
            width,
            height,
            max_width: limits.width(),
            max_height: limits.height(),
            max_area: limits.area(),
            sizes,
            tiles,
            extra_qualities: EXTRA_QUALITIES,
            extra_formats: EXTRA_FORMATS,
            extra_features: EXTRA_FEATURES,
        }
    }

    /// Serialize to the wire form.
    ///
    /// # Panics
    ///
    /// Panics only if `serde_json` breaks its own contract: serialization
    /// of this struct is structurally infallible (no maps, no non-string
    /// keys, no fallible `Serialize` impls).
    #[must_use]
    #[inline]
    pub fn to_json(&self) -> String {
        #[expect(
            clippy::expect_used,
            reason = "map-free static shape: to_string cannot fail"
        )]
        serde_json::to_string(self).expect("info.json serialization is infallible")
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::missing_panics_doc,
        reason = "a test's panic is its failure signal"
    )]

    use serde_json::{Value, json};

    use super::*;

    const WIDTH: NonZero<u32> = NonZero::new(100).expect("not zero");
    const HEIGHT: NonZero<u32> = NonZero::new(80).expect("not zero");
    const AREA: NonZero<u64> = NonZero::new(6000).expect("not zero");

    /// The document of a master with these levels and tiles, on a server
    /// with these limits: 100 pixels wide, 80 high, 6,000 in all.
    fn document(sizes: Vec<SizeEntry>, tiles: Vec<TileSet>) -> Value {
        let image = ImageDescription {
            width: 1024,
            height: 768,
            tiles,
            sizes,
        };
        let info = Info::new(
            "https://x/iiif/3/a".to_owned(),
            &image,
            Limits::new(WIDTH, HEIGHT, AREA),
        );
        serde_json::from_str(&info.to_json()).expect("info.json is JSON")
    }

    #[test]
    fn sizes_and_tiles_stay_inside_the_limits() {
        // Each limit met, and passed by a pixel.
        let sizes = [(1, 80), (1, 81), (100, 60), (100, 61), (101, 1)]
            .map(|(width, height)| SizeEntry { width, height });
        let tiles = [
            (75, None),
            (78, None),
            (81, None),
            (100, Some(60)),
            (101, Some(1)),
        ]
        .map(|(width, height)| TileSet {
            width,
            height,
            scale_factors: vec![1],
        });
        let published = document(sizes.to_vec(), tiles.to_vec());
        assert_eq!(
            published.get("sizes"),
            Some(&json!([
                { "width": 1_i32, "height": 80_i32 },
                { "width": 100_i32, "height": 60_i32 },
            ]))
        );
        assert_eq!(
            published.get("tiles"),
            Some(&json!([
                { "width": 75_i32, "scaleFactors": [1_i32] },
                { "width": 100_i32, "height": 60_i32, "scaleFactors": [1_i32] },
            ]))
        );

        let [.., past_width] = tiles;
        let untiled = document(Vec::new(), vec![past_width]);
        assert_eq!(untiled.get("tiles"), None);
    }

    #[test]
    fn the_extra_features_are_3_0_names() {
        assert_eq!(
            document(Vec::new(), Vec::new()).get("extraFeatures"),
            Some(&json!([
                "canonicalLinkHeader",
                "mirroring",
                "profileLinkHeader",
                "regionSquare",
                "rotationArbitrary",
                "sizeByConfinedWh",
                "sizeByWh",
                "sizeUpscaling",
            ]))
        );
    }
}
