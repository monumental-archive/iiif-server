// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The Image Information document (info.json), Image API 3.0 §5.
//!
//! Capability is baked in, not toggled: the only inputs here are the image
//! itself (dimensions, pyramid structure) and the deployment's numeric
//! limits. Everything else — profile, qualities, formats, features — is a
//! compile-time fact of the binary, identical for every image, which
//! [`capabilities`] gives.

use core::num::NonZero;

use serde::Serialize;

use crate::{
    grammar::{Format, Quality},
    image::pixel_count,
};

/// The v3 `@context` URI.
pub const CONTEXT: &str = "http://iiif.io/api/image/3/context.json";
/// The protocol URI, fixed by the spec.
pub const PROTOCOL: &str = "http://iiif.io/api/image";

/// The compliance level of this server, in both versions of the API.
pub(crate) const LEVEL: &str = "level2";

/// The URI of the document that says what this server's compliance level is
/// in a version of the API, `2` or `3`.
#[must_use = "this only writes the address as text: no `Link` header is set from it here"]
#[inline]
pub fn profile_uri(major: &str) -> String {
    format!("{PROTOCOL}/{major}/{LEVEL}.json")
}

/// What the info.json of a version of the API says of the server, whatever
/// the image.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Capabilities {
    /// The compliance level.
    pub level: &'static str,
    /// The formats it lists.
    pub formats: Vec<&'static str>,
    /// The qualities it lists.
    pub qualities: Vec<&'static str>,
    /// The features it lists.
    pub features: Vec<&'static str>,
}

/// What a 3.0 info.json says of the server: beside its level, what it has
/// beyond that.
#[must_use = "this only gathers what a document lists: none is written"]
#[inline]
pub fn capabilities() -> Capabilities {
    Capabilities {
        level: LEVEL,
        formats: Format::VARIANTS
            .iter()
            .filter(|format| !matches!(format, Format::Jpg | Format::Png))
            .map(|format| format.as_str())
            .collect(),
        // Level 2 requires `color` and `gray` where they apply to the image,
        // and leaves `bitonal` optional; the property lists what there is in
        // addition to `default`, so it names all three.
        qualities: Quality::VARIANTS
            .iter()
            .filter(|quality| **quality != Quality::Default)
            .map(|quality| quality.as_str())
            .collect(),
        features: FEATURES
            .iter()
            .filter(|feature| !feature.is_level_2)
            .map(|feature| feature.name)
            .collect(),
    }
}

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
    #[must_use = "limits bound nothing until a request or a document is given them"]
    pub const fn new(width: NonZero<u32>, height: NonZero<u32>, area: NonZero<u64>) -> Self {
        Self {
            width,
            height,
            area,
        }
    }

    /// Maximum output width in pixels.
    #[inline]
    #[must_use = "this only reads the limit on the width, and has no other effect"]
    pub const fn width(self) -> u32 {
        self.width.get()
    }

    /// Maximum output height in pixels.
    #[inline]
    #[must_use = "this only reads the limit on the height, and has no other effect"]
    pub const fn height(self) -> u32 {
        self.height.get()
    }

    /// Maximum output area in pixels.
    #[inline]
    #[must_use = "this only reads the limit on the area, and has no other effect"]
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
    pub width: NonZero<u32>,
    /// Full-resolution image height in pixels.
    pub height: NonZero<u32>,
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
    /// The compliance level.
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
    pub extra_qualities: Vec<&'static str>,
    /// Formats supported beyond the level-2 requirement.
    #[serde(rename = "extraFormats")]
    pub extra_formats: Vec<&'static str>,
    /// Feature names supported beyond the level-2 requirement.
    #[serde(rename = "extraFeatures")]
    pub extra_features: Vec<&'static str>,
}

/// A feature this binary supports, and what the two versions of the Image API
/// ask of level 2.
struct Feature {
    /// Its name in 3.0.
    name: &'static str,
    /// Whether 3.0's level 2 includes it.
    is_level_2: bool,
    /// Its name in 2.1, where 2.1's level 2 does not include it.
    beyond_level_2_1: Option<&'static str>,
}

/// A feature that level 2 includes in both versions.
const fn included(name: &'static str) -> Feature {
    Feature {
        name,
        is_level_2: true,
        beyond_level_2_1: None,
    }
}

/// A feature that level 2 includes in neither version, and its name in 2.1.
const fn beyond(name: &'static str, name_2_1: &'static str) -> Feature {
    Feature {
        name,
        is_level_2: false,
        beyond_level_2_1: Some(name_2_1),
    }
}

/// The features 3.0 names (§5.7), every one of which this binary supports.
const FEATURES: [Feature; 17] = [
    included("baseUriRedirect"),
    beyond("canonicalLinkHeader", "canonicalLinkHeader"),
    included("cors"),
    included("jsonldMediaType"),
    beyond("mirroring", "mirroring"),
    beyond("profileLinkHeader", "profileLinkHeader"),
    included("regionByPct"),
    included("regionByPx"),
    // Optional at every level of 2.1.
    Feature {
        name: "regionSquare",
        is_level_2: true,
        beyond_level_2_1: Some("regionSquare"),
    },
    beyond("rotationArbitrary", "rotationArbitrary"),
    included("rotationBy90s"),
    included("sizeByConfinedWh"),
    included("sizeByH"),
    included("sizeByPct"),
    included("sizeByW"),
    included("sizeByWh"),
    beyond("sizeUpscaling", "sizeAboveFull"),
];

/// The names 2.1 has for the features beyond its level 2.
pub(crate) fn features_beyond_level_2_1() -> Vec<&'static str> {
    FEATURES
        .iter()
        .filter_map(|feature| feature.beyond_level_2_1)
        .collect()
}

impl Info {
    /// Assemble the document for one image. `id` is the full base URI of
    /// the image (scheme, server, prefix, identifier — no trailing slash).
    #[must_use = "this only gathers what the document says: `to_json` writes it"]
    #[inline]
    pub fn new(id: String, image: &ImageDescription, limits: Limits) -> Self {
        let ImageDescription {
            width,
            height,
            tiles,
            sizes,
        } = image.within(limits);
        let Capabilities {
            level,
            formats,
            qualities,
            features,
        } = capabilities();
        Self {
            context: CONTEXT,
            id,
            type_: "ImageService3",
            protocol: PROTOCOL,
            profile: level,
            width: width.get(),
            height: height.get(),
            max_width: limits.width(),
            max_height: limits.height(),
            max_area: limits.area(),
            sizes,
            tiles,
            extra_qualities: qualities,
            extra_formats: formats,
            extra_features: features,
        }
    }

    /// Serialize to the wire form.
    ///
    /// # Panics
    ///
    /// Panics only if `serde_json` breaks its own contract: serialization
    /// of this struct is structurally infallible (no maps, no non-string
    /// keys, no fallible `Serialize` impls).
    #[must_use = "this only writes the document as text: nothing is sent"]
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
    use std::io::Cursor;

    use serde_json::{Value, json};

    use super::*;
    use crate::{
        codec::{
            DEFAULT_MAX_DECODE_PIXELS, open_master,
            tests::{answered, nonzero, stating},
        },
        colour::Engine,
    };

    const WIDTH: NonZero<u32> = NonZero::new(100).expect("not zero");
    const HEIGHT: NonZero<u32> = NonZero::new(80).expect("not zero");
    const AREA: NonZero<u64> = NonZero::new(6000).expect("not zero");

    /// The document of a master with these levels and tiles, on a server
    /// with these limits: 100 pixels wide, 80 high, 6,000 in all.
    fn document(sizes: Vec<SizeEntry>, tiles: Vec<TileSet>) -> Value {
        let image = ImageDescription {
            width: nonzero(1024),
            height: nonzero(768),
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

    /// The document of a 1024×768 pyramid that is stored a quarter turn from
    /// how it is viewed, and each size and tile it lists, asked for.
    #[test]
    fn a_master_stored_turned_is_described_as_viewed() {
        const PYRAMID: &[u8] = include_bytes!("../../../tests/fixtures/rgb_pyramid.tif");
        let file = stating(PYRAMID, 6);
        let master = open_master(
            Cursor::new(file.clone()),
            DEFAULT_MAX_DECODE_PIXELS,
            &Engine::default(),
        )
        .expect("the pyramid opens");
        let unlimited = Limits::new(
            NonZero::<u32>::MAX,
            NonZero::<u32>::MAX,
            NonZero::<u64>::MAX,
        );
        let info = Info::new("https://x/a".to_owned(), &master.describe(), unlimited);
        let told: Value = serde_json::from_str(&info.to_json()).expect("info.json is JSON");
        assert_eq!(
            ["width", "height", "sizes", "tiles"].map(|name| told.get(name)),
            [
                Some(&json!(768_i32)),
                Some(&json!(1024_i32)),
                Some(&json!([
                    { "width": 192_i32, "height": 256_i32 },
                    { "width": 384_i32, "height": 512_i32 },
                    { "width": 768_i32, "height": 1024_i32 },
                ])),
                Some(&json!([{ "width": 256_i32, "scaleFactors": [1_i32, 2_i32, 4_i32] }])),
            ]
        );
        for (request, size) in [
            ("full/192,256/0/default.png", (192, 256)),
            ("full/384,512/0/default.png", (384, 512)),
            ("full/768,1024/0/default.png", (768, 1024)),
            // The last tile of each scale factor, which the edge cuts.
            ("512,768,256,256/256,256/0/default.png", (256, 256)),
            ("512,512,256,512/128,256/0/default.png", (128, 256)),
            ("0,0,768,1024/192,256/0/default.png", (192, 256)),
        ] {
            let picture = answered(&file, request);
            assert_eq!((picture.width(), picture.height()), size, "{request}");
        }
    }

    /// The features of <https://iiif.io/api/image/3/level2.json>, as fetched
    /// on 2026-12-26.
    const LEVEL_2: [&str; 12] = [
        "baseUriRedirect",
        "cors",
        "jsonldMediaType",
        "regionByPct",
        "regionByPx",
        "regionSquare",
        "rotationBy90s",
        "sizeByConfinedWh",
        "sizeByH",
        "sizeByPct",
        "sizeByW",
        "sizeByWh",
    ];

    #[test]
    fn the_level_and_what_goes_beyond_it_are_listed() {
        let published = document(Vec::new(), Vec::new());
        assert_eq!(
            ["profile", "extraFormats", "extraQualities"].map(|name| published.get(name)),
            [
                Some(&json!("level2")),
                Some(&json!(["gif", "jp2", "pdf", "tif", "webp"])),
                Some(&json!(["color", "gray", "bitonal"])),
            ]
        );
    }

    #[test]
    fn the_extra_features_are_those_level_2_lacks() {
        let extra = [
            "canonicalLinkHeader",
            "mirroring",
            "profileLinkHeader",
            "rotationArbitrary",
            "sizeUpscaling",
        ];
        assert_eq!(
            document(Vec::new(), Vec::new()).get("extraFeatures"),
            Some(&json!(extra))
        );
        // In neither twice, and in one or the other every name there is.
        let mut both = [&LEVEL_2[..], &extra].concat();
        both.sort_unstable();
        assert_eq!(both, FEATURES.map(|feature| feature.name));
    }
}
