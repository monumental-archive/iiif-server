// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Typed IIIF Image API 3.0 request grammar.
//!
//! Parsing is strict: every accepted string is spec-legal, every value is
//! range-checked at parse time where the check needs no image dimensions.
//! Checks that need the image (region clipping, non-`^` size overflow,
//! server limits) happen at evaluation, not here.
//!
//! `Display` prints the *literal* canonical spelling of a value (integers
//! without leading zeros, floats per the spec's float-formatting rules).
//! Canonicalization against a concrete image (region → pixels, size →
//! `w,h`) is a separate evaluation-layer concern.

use core::{error::Error, fmt};

use strum::VariantArray;

use crate::{eval::EvalError, ident::decode_segment};

/// The image region to extract, per §4.1.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Region {
    /// `full` — the entire image.
    Full,
    /// `square` — centered square, side = the shorter image dimension.
    Square,
    /// `x,y,w,h` — pixel coordinates. `w`, `h` are non-zero (parse-time
    /// rule: zero width or height is always a 400).
    Pixels {
        /// Left edge, pixels from the left of the full image.
        x: u32,
        /// Top edge, pixels from the top of the full image.
        y: u32,
        /// Region width in pixels (non-zero).
        width: u32,
        /// Region height in pixels (non-zero).
        height: u32,
    },
    /// `pct:x,y,w,h` — percentages of full-image dimensions.
    Percent {
        /// Left edge as a percentage of full-image width.
        x: f64,
        /// Top edge as a percentage of full-image height.
        y: f64,
        /// Region width as a percentage of full-image width.
        width: f64,
        /// Region height as a percentage of full-image height.
        height: f64,
    },
}

/// How the scaled dimensions are derived, per §4.2 (without the `^` flag,
/// which lives on [`Size`]).
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum SizeKind {
    /// `max` — maximum size available under server limits.
    Max,
    /// `w,` — exact width, aspect preserved.
    Width(u32),
    /// `,h` — exact height, aspect preserved.
    Height(u32),
    /// `pct:n` — scale by percentage of the extracted region.
    Percent(f64),
    /// `w,h` — exact dimensions, aspect NOT preserved.
    WidthHeight(u32, u32),
    /// `!w,h` — best fit inside `w`×`h`, aspect preserved.
    Confined(u32, u32),
}

/// The size parameter: an optional `^` upscale flag plus a [`SizeKind`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Size {
    /// `^` prefix: upscaling beyond the extracted region is permitted.
    pub upscale: bool,
    /// How the scaled dimensions are derived.
    pub kind: SizeKind,
}

/// The rotation parameter, per §4.3: optional mirror, then clockwise
/// degrees in `0..=360`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Rotation {
    /// `!` prefix: mirror on the vertical axis before rotating.
    pub mirror: bool,
    /// Clockwise rotation in degrees, `0..=360`.
    pub degrees: f64,
}

/// The quality parameter, per §4.4.
///
/// What a request may name and what an info.json lists are both read from
/// [`Quality::VARIANTS`], so a quality is added here and nowhere else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::VariantArray)]
#[non_exhaustive]
pub enum Quality {
    /// `default` — the image as stored, no colorspace change.
    Default,
    /// `color` — full colour.
    Color,
    /// `gray` — greyscale.
    Gray,
    /// `bitonal` — one bit per pixel.
    Bitonal,
}

/// The format parameter, per §4.5: every one the specification names, all of
/// which are encoded.
///
/// What a request may name and what an info.json lists, in this order, are
/// both read from [`Format::VARIANTS`], so a format is added here and nowhere
/// else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::VariantArray)]
#[non_exhaustive]
pub enum Format {
    /// `gif` — GIF.
    Gif,
    /// `jp2` — JPEG 2000.
    Jp2,
    /// `jpg` — JPEG.
    Jpg,
    /// `pdf` — single-page PDF wrapping the raster.
    Pdf,
    /// `png` — PNG.
    Png,
    /// `tif` — TIFF.
    Tif,
    /// `webp` — WebP.
    Webp,
}

/// A complete parsed image request:
/// `{region}/{size}/{rotation}/{quality}.{format}`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ImageRequest {
    /// The region parameter (first path segment).
    pub region: Region,
    /// The size parameter (second path segment).
    pub size: Size,
    /// The rotation parameter (third path segment).
    pub rotation: Rotation,
    /// The quality parameter (final segment, before the dot).
    pub quality: Quality,
    /// The format parameter (final segment, after the dot).
    pub format: Format,
}

/// Which request component failed to parse. Every variant maps to a 400.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "the server names the refusal of each in a `match` with no \
              wildcard arm, so that one added here does not compile there \
              without a refusal of its own. No crate here is published."
)]
pub enum Component {
    /// The region segment failed to parse.
    Region,
    /// The size segment failed to parse.
    Size,
    /// The rotation segment failed to parse.
    Rotation,
    /// The quality segment failed to parse.
    Quality,
    /// The format suffix failed to parse.
    Format,
    /// The path didn't have the `region/size/rotation/quality.format` shape.
    Structure,
}

/// What is wrong with a component that failed to parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Fault {
    /// It is not of the parameter's form.
    Malformed,
    /// It is, with a number outside the range that has a meaning. In words,
    /// what the number asks for.
    OutOfRange(&'static str),
}

/// A parse failure: the offending component, what is wrong with it, and the
/// input that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParseError {
    /// Which component rejected the input.
    pub component: Component,
    /// What is wrong with it.
    pub fault: Fault,
    /// The text that failed to parse, percent-decoded; as it was sent where
    /// it does not decode, and where the component is the whole path.
    pub input: String,
}

impl ParseError {
    /// `input` is not of the form `component` has.
    pub(crate) fn malformed(component: Component, input: &str) -> Self {
        Self {
            component,
            fault: Fault::Malformed,
            input: input.to_owned(),
        }
    }

    /// `input` has the form of `component`, and a number outside its range,
    /// which is `why` it is refused.
    fn out_of_range(component: Component, input: &str, why: &'static str) -> Self {
        Self {
            component,
            fault: Fault::OutOfRange(why),
            input: input.to_owned(),
        }
    }
}

impl fmt::Display for ParseError {
    #[inline]
    #[expect(
        clippy::use_debug,
        reason = "`{:?}` deliberately: `self.input` is the client's own \
                      text, decoded, and Debug's escaping is what keeps a \
                      control character or a newline out of a log line or \
                      an error body verbatim. Display here would echo \
                      attacker bytes unquoted."
    )]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what = match self.component {
            Component::Region => "region",
            Component::Size => "size",
            Component::Rotation => "rotation",
            Component::Quality => "quality",
            Component::Format => "format",
            Component::Structure => "request path",
        };
        match self.fault {
            Fault::Malformed => write!(f, "malformed {what}: {:?}", self.input),
            Fault::OutOfRange(why) => write!(f, "{why}: {:?}", self.input),
        }
    }
}

impl Error for ParseError {}

/// The text a segment of a request's path spells, percent-decoded.
///
/// One that spells none, for a malformed escape or bytes that are not UTF-8,
/// is given as it was sent. It holds a `%`, which no component does, so the
/// component's own parser refuses it by name.
fn segment_text(raw: &str) -> String {
    decode_segment(raw)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_else(|| raw.to_owned())
}

/// One or more ASCII digits, nothing else.
fn is_digits(input: &str) -> bool {
    !input.is_empty() && input.bytes().all(|byte| byte.is_ascii_digit())
}

/// Strict unsigned decimal integer: [`is_digits`], where `u32::from_str`
/// alone would also take a leading `+`.
///
/// Leading zeros are accepted (the canonical print normalizes them away). A
/// number past `u32` is read as the largest: a legal request may name one past
/// every image, and what is compared with it is no larger.
fn parse_u32(input: &str) -> Option<u32> {
    is_digits(input).then(|| input.parse().unwrap_or(u32::MAX))
}

/// Strict non-negative decimal float per the spec's float rules: decimal
/// digits and at most one `.`, with digits on both sides (`0.9`, not `.9`
/// or `9.` or `+0.9` or `9e1`). One past `f64::MAX` is read as that, as
/// [`parse_u32`] reads one past its type.
fn parse_f64(input: &str) -> Option<f64> {
    let valid = match input.split_once('.') {
        Some((int, frac)) => is_digits(int) && is_digits(frac),
        None => is_digits(input),
    };
    if !valid {
        return None;
    }
    // Grammar-valid decimal strings always parse, but one past `f64::MAX`
    // parses to infinity.
    let value: f64 = input.parse().ok()?;
    Some(value.min(f64::MAX))
}

/// The four numbers of a region, each read by `number`, and nothing else.
fn four<T>(input: &str, number: impl Fn(&str) -> Option<T>) -> Option<[T; 4]> {
    let numbers: Vec<T> = input.split(',').map(number).collect::<Option<_>>()?;
    numbers.try_into().ok()
}

/// Print a float per the spec's canonical float rules: integer spelling if
/// the value is integral, otherwise shortest round-trip decimal.
///
/// Rust's `Display` for `f64` already implements exactly these rules:
/// shortest round-trip decimal, no exponent notation, integral values
/// without a trailing `.0`, sub-one values with the leading `0`, and never
/// a trailing zero.
pub(crate) fn fmt_f64(value: f64) -> String {
    format!("{value}")
}

impl Region {
    /// # Errors
    ///
    /// Returns a [`ParseError`] (HTTP 400) when the input is not a
    /// spec-legal region.
    #[inline]
    pub fn parse(input: &str) -> Result<Self, ParseError> {
        let malformed = || ParseError::malformed(Component::Region, input);
        let refused = |why| Err(ParseError::out_of_range(Component::Region, input, why));
        let no_pixels = "region has no pixels";
        match input {
            "full" => return Ok(Self::Full),
            "square" => return Ok(Self::Square),
            _ => {}
        }
        if let Some(rest) = input.strip_prefix("pct:") {
            let [x, y, width, height] = four(rest, parse_f64).ok_or_else(malformed)?;
            if width <= 0.0_f64 || height <= 0.0_f64 {
                return refused(no_pixels);
            }
            if x >= 100.0_f64 || y >= 100.0_f64 {
                return refused(EvalError::RegionOutOfBounds.as_str());
            }
            return Ok(Self::Percent {
                x,
                y,
                width,
                height,
            });
        }
        let [x, y, width, height] = four(input, parse_u32).ok_or_else(malformed)?;
        if width == 0 || height == 0 {
            return refused(no_pixels);
        }
        Ok(Self::Pixels {
            x,
            y,
            width,
            height,
        })
    }
}

impl fmt::Display for Region {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Full => f.write_str("full"),
            Self::Square => f.write_str("square"),
            Self::Pixels {
                x,
                y,
                width,
                height,
            } => write!(f, "{x},{y},{width},{height}"),
            Self::Percent {
                x,
                y,
                width,
                height,
            } => write!(
                f,
                "pct:{},{},{},{}",
                fmt_f64(x),
                fmt_f64(y),
                fmt_f64(width),
                fmt_f64(height)
            ),
        }
    }
}

impl Size {
    /// A size parameter from its two parts.
    ///
    /// A constructor rather than a struct literal because the type is
    /// `#[non_exhaustive]`; the parser is the usual producer, and this is
    /// for callers that build one directly.
    #[inline]
    #[must_use = "a size scales nothing until a request that holds it is served"]
    pub const fn new(upscale: bool, kind: SizeKind) -> Self {
        Self { upscale, kind }
    }

    /// # Errors
    ///
    /// Returns a [`ParseError`] (HTTP 400) when the input is not a
    /// spec-legal size, including `pct:` values over 100 without the `^`
    /// upscale flag.
    #[inline]
    pub fn parse(input: &str) -> Result<Self, ParseError> {
        let malformed = || ParseError::malformed(Component::Size, input);
        let refused = |why| Err(ParseError::out_of_range(Component::Size, input, why));
        let side = |text| parse_u32(text).ok_or_else(malformed);
        let (upscale, rest) = input
            .strip_prefix('^')
            .map_or((false, input), |rest| (true, rest));
        let kind = if rest == "max" {
            SizeKind::Max
        } else if let Some(pct) = rest.strip_prefix("pct:") {
            SizeKind::Percent(parse_f64(pct).ok_or_else(malformed)?)
        } else if let Some(confined) = rest.strip_prefix('!') {
            let (width, height) = confined.split_once(',').ok_or_else(malformed)?;
            SizeKind::Confined(side(width)?, side(height)?)
        } else {
            match rest.split_once(',').ok_or_else(malformed)? {
                (width, "") => SizeKind::Width(side(width)?),
                ("", height) => SizeKind::Height(side(height)?),
                (width, height) => SizeKind::WidthHeight(side(width)?, side(height)?),
            }
        };
        let is_empty = match kind {
            SizeKind::Max => false,
            SizeKind::Width(length) | SizeKind::Height(length) => length == 0,
            SizeKind::Percent(percent) => percent <= 0.0_f64,
            SizeKind::WidthHeight(width, height) | SizeKind::Confined(width, height) => {
                width == 0 || height == 0
            }
        };
        if is_empty {
            return refused("size has no pixels");
        }
        // Without `^`, pct > 100 would upscale — always a 400.
        if !upscale && matches!(kind, SizeKind::Percent(percent) if percent > 100.0_f64) {
            return refused(EvalError::UpscaleWithoutFlag.as_str());
        }
        Ok(Self { upscale, kind })
    }
}

impl fmt::Display for Size {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.upscale {
            f.write_str("^")?;
        }
        match self.kind {
            SizeKind::Max => f.write_str("max"),
            SizeKind::Width(width) => write!(f, "{width},"),
            SizeKind::Height(height) => write!(f, ",{height}"),
            SizeKind::Percent(n) => write!(f, "pct:{}", fmt_f64(n)),
            SizeKind::WidthHeight(width, height) => write!(f, "{width},{height}"),
            SizeKind::Confined(width, height) => write!(f, "!{width},{height}"),
        }
    }
}

impl Rotation {
    /// A rotation parameter from its two parts.
    ///
    /// A constructor rather than a struct literal because the type is
    /// `#[non_exhaustive]`; the parser is the usual producer, and this is
    /// for callers that build one directly.
    #[inline]
    #[must_use = "a rotation turns nothing until a request that holds it is served"]
    pub const fn new(mirror: bool, degrees: f64) -> Self {
        Self { mirror, degrees }
    }

    /// # Errors
    ///
    /// Returns a [`ParseError`] (HTTP 400) when the input is not a
    /// spec-legal rotation (optional `!`, then degrees in `0..=360`).
    #[inline]
    pub fn parse(input: &str) -> Result<Self, ParseError> {
        let (mirror, rest) = input
            .strip_prefix('!')
            .map_or((false, input), |rest| (true, rest));
        let degrees =
            parse_f64(rest).ok_or_else(|| ParseError::malformed(Component::Rotation, input))?;
        // "any floating point number from 0 to 360" — inclusive.
        if degrees > 360.0_f64 {
            return Err(ParseError::out_of_range(
                Component::Rotation,
                input,
                "rotation is past 360 degrees",
            ));
        }
        Ok(Self { mirror, degrees })
    }

    /// Whether this rotation is a quarter-turn (0/90/180/270/360), the set
    /// core milestones implement natively; anything else is arbitrary
    /// rotation.
    #[must_use = "this only tests the angle, and has no other effect"]
    #[inline]
    pub fn is_quarter_turn(&self) -> bool {
        self.degrees % 90.0 == 0.0
    }
}

impl fmt::Display for Rotation {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.mirror {
            f.write_str("!")?;
        }
        f.write_str(&fmt_f64(self.degrees))
    }
}

impl Quality {
    /// Every quality there is.
    pub const VARIANTS: &[Self] = <Self as VariantArray>::VARIANTS;

    /// # Errors
    ///
    /// Returns a [`ParseError`] (HTTP 400) when the input is not one of
    /// the four v3 quality names.
    #[inline]
    pub fn parse(input: &str) -> Result<Self, ParseError> {
        Self::VARIANTS
            .iter()
            .copied()
            .find(|quality| quality.as_str() == input)
            .ok_or_else(|| ParseError::malformed(Component::Quality, input))
    }

    /// The spec's lowercase parameter spelling.
    #[must_use = "this only spells the quality, and has no other effect"]
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Color => "color",
            Self::Gray => "gray",
            Self::Bitonal => "bitonal",
        }
    }
}

impl fmt::Display for Quality {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Format {
    /// Every format there is.
    pub const VARIANTS: &[Self] = <Self as VariantArray>::VARIANTS;

    /// # Errors
    ///
    /// Returns a [`ParseError`] (HTTP 400) when the input is not one of
    /// the seven spec-enumerated format names.
    #[inline]
    pub fn parse(input: &str) -> Result<Self, ParseError> {
        Self::VARIANTS
            .iter()
            .copied()
            .find(|format| format.as_str() == input)
            .ok_or_else(|| ParseError::malformed(Component::Format, input))
    }

    /// The spec's lowercase extension spelling.
    #[must_use = "this only spells the format, and has no other effect"]
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Jpg => "jpg",
            Self::Tif => "tif",
            Self::Png => "png",
            Self::Gif => "gif",
            Self::Jp2 => "jp2",
            Self::Pdf => "pdf",
            Self::Webp => "webp",
        }
    }

    /// The Content-Type this format is served with.
    #[must_use = "this only names the type: no `Content-Type` header is set from it here"]
    #[inline]
    pub const fn media_type(self) -> &'static str {
        match self {
            Self::Jpg => "image/jpeg",
            Self::Tif => "image/tiff",
            Self::Png => "image/png",
            Self::Gif => "image/gif",
            Self::Jp2 => "image/jp2",
            Self::Pdf => "application/pdf",
            Self::Webp => "image/webp",
        }
    }
}

impl fmt::Display for Format {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl ImageRequest {
    /// A complete request from its five parsed components, in the order
    /// they appear in the path.
    ///
    /// A constructor rather than a struct literal because the type is
    /// `#[non_exhaustive]`; [`ImageRequest::parse`] is the usual
    /// producer, and this is for callers that build one directly.
    #[inline]
    #[must_use = "a request makes no picture until it is evaluated and served"]
    pub const fn new(
        region: Region,
        size: Size,
        rotation: Rotation,
        quality: Quality,
        format: Format,
    ) -> Self {
        Self {
            region,
            size,
            rotation,
            quality,
            format,
        }
    }

    /// Parse the four path segments after the identifier:
    /// `{region}/{size}/{rotation}/{quality}.{format}`.
    ///
    /// The input is the raw path suffix, already split from the identifier
    /// by the router; it must contain exactly three `/` separators. Each
    /// segment is percent-decoded once, after the split, so an encoded `/`
    /// separates nothing.
    ///
    /// # Errors
    ///
    /// Returns a [`ParseError`] (HTTP 400) naming the first component that
    /// failed, or [`Component::Structure`] when the path shape itself is
    /// wrong.
    #[inline]
    pub fn parse(path: &str) -> Result<Self, ParseError> {
        Self::parse_with(path, Size::parse)
    }

    /// [`ImageRequest::parse`], with the size read by `parse_size`: all that
    /// differs between the versions of the API.
    ///
    /// # Errors
    ///
    /// As [`ImageRequest::parse`].
    pub(crate) fn parse_with(
        path: &str,
        parse_size: impl FnOnce(&str) -> Result<Size, ParseError>,
    ) -> Result<Self, ParseError> {
        let structure = || ParseError::malformed(Component::Structure, path);
        let segments: Vec<String> = path.split('/').map(segment_text).collect();
        let [region, size, rotation, last] = segments.as_slice() else {
            return Err(structure());
        };
        // rsplit: quality values never contain '.', so the first '.' from
        // the right separates quality from format.
        let (quality, format) = last.rsplit_once('.').ok_or_else(structure)?;
        Ok(Self {
            region: Region::parse(region)?,
            size: parse_size(size)?,
            rotation: Rotation::parse(rotation)?,
            quality: Quality::parse(quality)?,
            format: Format::parse(format)?,
        })
    }
}

impl fmt::Display for ImageRequest {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}/{}/{}/{}.{}",
            self.region, self.size, self.rotation, self.quality, self.format
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_valid() {
        assert_eq!(Region::parse("full"), Ok(Region::Full));
        assert_eq!(Region::parse("square"), Ok(Region::Square));
        assert_eq!(
            Region::parse("0,0,1,1"),
            Ok(Region::Pixels {
                x: 0,
                y: 0,
                width: 1,
                height: 1
            })
        );
        assert_eq!(
            Region::parse("125,15,120,140"),
            Ok(Region::Pixels {
                x: 125,
                y: 15,
                width: 120,
                height: 140
            })
        );
        // Leading zeros are accepted; canonical print normalizes.
        assert_eq!(
            Region::parse("007,0,1,1"),
            Ok(Region::Pixels {
                x: 7,
                y: 0,
                width: 1,
                height: 1
            })
        );
        assert_eq!(
            Region::parse("pct:41.6,7.5,40,70"),
            Ok(Region::Percent {
                x: 41.6_f64,
                y: 7.5_f64,
                width: 40.0_f64,
                height: 70.0_f64
            })
        );
        assert_eq!(
            Region::parse("pct:0,0,100,100"),
            Ok(Region::Percent {
                x: 0.0_f64,
                y: 0.0_f64,
                width: 100.0_f64,
                height: 100.0_f64
            })
        );
    }

    #[test]
    fn region_invalid() {
        for input in [
            "",
            "fully",
            "Full",
            "FULL",
            " full",
            "full ",
            "1,2,3",
            "1,2,3,4,5",
            "1,2,3,",
            ",1,2,3",
            "-1,0,1,1",
            "0,0,0,1",
            "0,0,1,0",
            "1.5,0,1,1",
            "0x1,0,1,1",
            "pct:1,2,3",
            "pct:1,2,3,4,5",
            "pct:0,0,0,100",
            "pct:0,0,100,0",
            "pct:100,0,1,1",
            "pct:0,100,1,1",
            "pct:.5,0,1,1",
            "pct:0.,0,1,1",
            "pct:+1,0,1,1",
            "pct:1e2,0,1,1",
            "pct:NaN,0,1,1",
            "pct:inf,0,1,1",
            "+1,0,1,1",
            "pct:-0.1,0,1,1",
        ] {
            assert!(Region::parse(input).is_err(), "should reject {input:?}");
        }
    }

    #[test]
    fn size_valid() {
        assert_eq!(
            Size::parse("max"),
            Ok(Size {
                upscale: false,
                kind: SizeKind::Max
            })
        );
        assert_eq!(
            Size::parse("^max"),
            Ok(Size {
                upscale: true,
                kind: SizeKind::Max
            })
        );
        assert_eq!(
            Size::parse("150,"),
            Ok(Size {
                upscale: false,
                kind: SizeKind::Width(150)
            })
        );
        assert_eq!(
            Size::parse("^360,"),
            Ok(Size {
                upscale: true,
                kind: SizeKind::Width(360)
            })
        );
        assert_eq!(
            Size::parse(",150"),
            Ok(Size {
                upscale: false,
                kind: SizeKind::Height(150)
            })
        );
        assert_eq!(
            Size::parse("pct:50"),
            Ok(Size {
                upscale: false,
                kind: SizeKind::Percent(50.0)
            })
        );
        assert_eq!(
            Size::parse("pct:100"),
            Ok(Size {
                upscale: false,
                kind: SizeKind::Percent(100.0)
            })
        );
        assert_eq!(
            Size::parse("^pct:120"),
            Ok(Size {
                upscale: true,
                kind: SizeKind::Percent(120.0)
            })
        );
        assert_eq!(
            Size::parse("225,100"),
            Ok(Size {
                upscale: false,
                kind: SizeKind::WidthHeight(225, 100)
            })
        );
        assert_eq!(
            Size::parse("!225,100"),
            Ok(Size {
                upscale: false,
                kind: SizeKind::Confined(225, 100)
            })
        );
        assert_eq!(
            Size::parse("^!360,360"),
            Ok(Size {
                upscale: true,
                kind: SizeKind::Confined(360, 360)
            })
        );
    }

    #[test]
    fn size_invalid() {
        for input in [
            "",
            "^",
            "full",
            "Max",
            "^^max",
            "pct:0",
            "pct:101",
            "pct:100.001",
            "pct:",
            "^pct:",
            "pct:-1",
            "pct:1e1",
            "0,",
            ",0",
            "0,100",
            "100,0",
            ",",
            "!,",
            "!100,",
            "!,100",
            "!0,1",
            "150",
            "^150",
            "150,,",
            ",,150",
            "1.5,",
            ",1.5",
            "%5Emax",
        ] {
            assert!(Size::parse(input).is_err(), "should reject {input:?}");
        }
    }

    #[test]
    fn rotation_valid() {
        assert_eq!(
            Rotation::parse("0"),
            Ok(Rotation {
                mirror: false,
                degrees: 0.0
            })
        );
        assert_eq!(
            Rotation::parse("90"),
            Ok(Rotation {
                mirror: false,
                degrees: 90.0
            })
        );
        assert_eq!(
            Rotation::parse("360"),
            Ok(Rotation {
                mirror: false,
                degrees: 360.0
            })
        );
        assert_eq!(
            Rotation::parse("22.5"),
            Ok(Rotation {
                mirror: false,
                degrees: 22.5
            })
        );
        assert_eq!(
            Rotation::parse("!0"),
            Ok(Rotation {
                mirror: true,
                degrees: 0.0
            })
        );
        assert_eq!(
            Rotation::parse("!337.5"),
            Ok(Rotation {
                mirror: true,
                degrees: 337.5
            })
        );
    }

    #[test]
    fn rotation_invalid() {
        for input in [
            "", "!", "-0", "-90", "360.001", "361", "1e2", ".5", "90.", "+90", "9O",
        ] {
            assert!(Rotation::parse(input).is_err(), "should reject {input:?}");
        }
    }

    #[test]
    fn quarter_turns() {
        for (input, quarter) in [
            ("0", true),
            ("90", true),
            ("180", true),
            ("270", true),
            ("360", true),
            ("22.5", false),
            ("90.1", false),
        ] {
            assert_eq!(
                Rotation::parse(input).map(|rotation| rotation.is_quarter_turn()),
                Ok(quarter),
                "{input}"
            );
        }
    }

    #[test]
    fn quality_and_format() {
        assert_eq!(Quality::parse("default"), Ok(Quality::Default));
        assert_eq!(Quality::parse("bitonal"), Ok(Quality::Bitonal));
        // "native" is the v2 name, not v3's.
        for input in ["native", "grey"] {
            let refusal = ParseError::malformed(Component::Quality, input);
            assert_eq!(Quality::parse(input), Err(refusal));
        }
        assert_eq!(Format::parse("jpg"), Ok(Format::Jpg));
        assert_eq!(Format::parse("webp"), Ok(Format::Webp));
        for input in ["jpeg", "tiff", "JPG"] {
            let refusal = ParseError::malformed(Component::Format, input);
            assert_eq!(Format::parse(input), Err(refusal));
        }
    }

    #[test]
    fn media_types() {
        for (format, media_type) in [
            (Format::Jpg, "image/jpeg"),
            (Format::Tif, "image/tiff"),
            (Format::Png, "image/png"),
            (Format::Gif, "image/gif"),
            (Format::Jp2, "image/jp2"),
            (Format::Pdf, "application/pdf"),
            (Format::Webp, "image/webp"),
        ] {
            assert_eq!(format.media_type(), media_type);
        }
    }

    #[test]
    fn each_refusal_names_its_component_and_its_input() {
        for (path, message) in [
            ("full/max/0", r#"malformed request path: "full/max/0""#),
            ("whole/max/0/default.jpg", r#"malformed region: "whole""#),
            ("full/huge/0/default.jpg", r#"malformed size: "huge""#),
            ("full/max/abc/default.jpg", r#"malformed rotation: "abc""#),
            ("full/max/0/grey.jpg", r#"malformed quality: "grey""#),
            ("full/max/0/default.bmp", r#"malformed format: "bmp""#),
            // A control character reaches the client escaped.
            ("full/a\nb/0/default.jpg", r#"malformed size: "a\nb""#),
            ("full/a%0Ab/0/default.jpg", r#"malformed size: "a\nb""#),
            // Decoded once, and after the split.
            ("full/%255Emax/0/default.jpg", r#"malformed size: "%5Emax""#),
            ("full/max%2F0/0/default.jpg", r#"malformed size: "max/0""#),
            (
                "full%2Fmax/0/default.jpg",
                r#"malformed request path: "full%2Fmax/0/default.jpg""#,
            ),
            // What does not decode is named as it was sent.
            ("%5/max/0/default.jpg", r#"malformed region: "%5""#),
            ("full/%FF/0/default.jpg", r#"malformed size: "%FF""#),
            ("full/max/%GG/default.jpg", r#"malformed rotation: "%GG""#),
            ("full/max/0/%FF.jpg", r#"malformed quality: "%FF""#),
            ("full/max/0/default.%", r#"malformed format: "%""#),
        ] {
            assert_eq!(
                ImageRequest::parse(path).map_err(|refusal| refusal.to_string()),
                Err(message.to_owned())
            );
        }
    }

    /// Digits alone, but past what a `u32` or an `f64` holds.
    #[test]
    fn a_number_past_its_type_is_its_largest() {
        assert_eq!(
            Region::parse("4294967296,4294967295,99999999999,1"),
            Ok(Region::Pixels {
                x: u32::MAX,
                y: u32::MAX,
                width: u32::MAX,
                height: 1
            })
        );
        assert_eq!(
            Size::parse("!4294967296,1"),
            Ok(Size::new(false, SizeKind::Confined(u32::MAX, 1)))
        );
        assert_eq!(
            Size::parse(&format!("^pct:{}.5", "9".repeat(400))),
            Ok(Size::new(true, SizeKind::Percent(f64::MAX)))
        );
    }

    #[test]
    fn a_number_out_of_range_is_said_to_be() {
        let upscale = "requested size exceeds the extracted region (use the ^ prefix)";
        for (path, why, input) in [
            (
                "full/200,/361/default.jpg",
                "rotation is past 360 degrees",
                "361",
            ),
            ("full/0,/0/default.jpg", "size has no pixels", "0,"),
            ("full/,0/0/default.jpg", "size has no pixels", ",0"),
            ("full/1,0/0/default.jpg", "size has no pixels", "1,0"),
            ("full/!0,1/0/default.jpg", "size has no pixels", "!0,1"),
            ("full/pct:0/0/default.jpg", "size has no pixels", "pct:0"),
            (
                "0,0,0,10/max/0/default.jpg",
                "region has no pixels",
                "0,0,0,10",
            ),
            (
                "0,0,10,0/max/0/default.jpg",
                "region has no pixels",
                "0,0,10,0",
            ),
            (
                "pct:0,0,0,9/max/0/default.jpg",
                "region has no pixels",
                "pct:0,0,0,9",
            ),
            (
                "pct:0,0,9,0/max/0/default.jpg",
                "region has no pixels",
                "pct:0,0,9,0",
            ),
            (
                "pct:100,0,10,10/max/0/default.jpg",
                "region is outside the image bounds",
                "pct:100,0,10,10",
            ),
            (
                "pct:0,100,10,10/max/0/default.jpg",
                "region is outside the image bounds",
                "pct:0,100,10,10",
            ),
            ("full/pct:101/0/default.jpg", upscale, "pct:101"),
            // One that is not a number at all is still not of the form.
            ("full/200,/abc/default.jpg", "malformed rotation", "abc"),
            ("full/0,abc/0/default.jpg", "malformed size", "0,abc"),
            ("0,0,0,x/max/0/default.jpg", "malformed region", "0,0,0,x"),
        ] {
            assert_eq!(
                ImageRequest::parse(path).map_err(|refusal| refusal.to_string()),
                Err(format!("{why}: {input:?}")),
                "{path}"
            );
        }
    }

    #[test]
    fn full_request() {
        for input in [
            "full/max/0/default.jpg",
            "125,15,120,140/90,/!345.3/gray.png",
        ] {
            assert_eq!(
                ImageRequest::parse(input).map(|request| request.to_string()),
                Ok(input.to_owned())
            );
        }
        for input in [
            "full/max/0/default",
            "full/max/0.jpg",
            "full/max/0/default.jpg/extra",
            "/full/max/0/default.jpg",
            "full/max/0/default.jpg.png",
        ] {
            assert!(
                ImageRequest::parse(input).is_err(),
                "should reject {input:?}"
            );
        }
    }

    #[test]
    fn float_canonical_print() {
        assert_eq!(fmt_f64(0.0), "0");
        assert_eq!(fmt_f64(90.0), "90");
        assert_eq!(fmt_f64(22.5), "22.5");
        assert_eq!(fmt_f64(0.9), "0.9");
        assert_eq!(fmt_f64(360.0), "360");
    }
}
