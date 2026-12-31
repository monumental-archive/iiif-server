// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Request evaluation: a parsed [`ImageRequest`] plus concrete image
//! dimensions and deployment limits become an executable [`Plan`] — or a
//! spec-mandated error.
//!
//! All the dimension-dependent rules the grammar could not check live here.

use core::{
    error::Error,
    fmt,
    num::{NonZero, NonZeroU64},
};

use num_traits::cast::ToPrimitive as _;

use crate::{
    grammar::{Format, ImageRequest, Quality, Region, Rotation, Size, SizeKind},
    image::{Layout, pixel_count},
    info::Limits,
};

/// Round a non-negative float to `u32`, saturating at the type's ceiling.
///
/// Saturated values are always caught by the bounds/limits checks that
/// follow every call site — saturation just keeps the arithmetic total.
fn round_u32(value: f64) -> u32 {
    value.round().to_u32().unwrap_or(u32::MAX)
}

/// Floor variant of [`round_u32`].
fn floor_u32(value: f64) -> u32 {
    value.floor().to_u32().unwrap_or(u32::MAX)
}

/// `percent` of `length` pixels, to the nearest pixel.
fn percent_of(percent: f64, length: u32) -> u32 {
    round_u32(percent / 100.0_f64 * f64::from(length))
}

/// Which whole pixel a length between two of them goes to.
#[derive(Clone, Copy)]
enum Rounding {
    /// The nearest, a half going up.
    Nearest,
    /// The one below.
    Down,
}

impl Rounding {
    /// `length` in whole pixels.
    fn whole(self, length: f64) -> u32 {
        match self {
            Self::Nearest => round_u32(length),
            Self::Down => floor_u32(length),
        }
    }

    /// `length` scaled as `from` is to `to`, in whole pixels. It is worked
    /// out in whole numbers, so that a half is exactly one, and saturates as
    /// [`round_u32`] does.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "the product of two `u32` fits a `u64` with room for one more, \
                  and a remainder is less than its divisor."
    )]
    fn scaled(self, length: u32, from: NonZero<u32>, to: u32) -> u32 {
        let product = u64::from(length) * u64::from(to);
        let divisor = NonZeroU64::from(from);
        let rest = product % divisor;
        let goes_up = match self {
            Self::Nearest => rest >= divisor.get() - rest,
            Self::Down => false,
        };
        u32::try_from(product / divisor + u64::from(goes_up)).unwrap_or(u32::MAX)
    }
}

/// `length` scaled as `from` is to `to`, to the nearest pixel.
fn in_proportion(length: u32, from: NonZero<u32>, to: u32) -> u32 {
    Rounding::Nearest.scaled(length, from, to)
}

/// `length` pixels from `start`, cut at the image's edge, or `None` when
/// that leaves none.
fn clipped(start: u32, length: u32, full: NonZero<u32>) -> Option<NonZero<u32>> {
    let room = full.get().checked_sub(start)?;
    NonZero::new(length.min(room))
}

/// The extracted region in full-resolution pixel coordinates, already
/// clipped to the image edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CropRect {
    /// Left edge in full-resolution pixels.
    pub x: u32,
    /// Top edge in full-resolution pixels.
    pub y: u32,
    /// Width in full-resolution pixels.
    pub width: NonZero<u32>,
    /// Height in full-resolution pixels.
    pub height: NonZero<u32>,
}

/// A fully evaluated request: everything the pipeline needs, nothing the
/// client sent left uninterpreted.
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::partial_pub_fields,
    reason = "the public fields are the plan a caller acts on; the \
              private ones are what the canonical paths of both API \
              versions are read from. Making those public would invite a \
              caller to depend on how the spelling is chosen."
)]
pub struct Plan {
    /// Region to extract, clipped, in full-resolution pixels.
    pub crop: CropRect,
    /// Output dimensions after scaling (before rotation swaps them).
    pub out_w: NonZero<u32>,
    /// Output height after scaling (before rotation swaps them).
    pub out_h: NonZero<u32>,
    /// Mirror before rotation.
    pub mirror: bool,
    /// Clockwise degrees, normalized to `0.0..360.0`.
    pub degrees: f64,
    /// Requested quality, passed through to the raster stage.
    pub quality: Quality,
    /// Requested output format, passed through to the encode stage.
    pub format: Format,
    /// Whether the scale step upscales beyond the extracted region — used
    /// for the canonical `^` spelling.
    pub upscales: bool,
    /// Whether the output is the largest the limits allow: what `max` gives
    /// for this region or, for an upscale, what `^max` gives.
    is_largest: bool,
    /// The quality the canonical paths name: `default` wherever the picture
    /// is the one it gives.
    canonical_quality: Quality,
    /// Full image width, kept for canonical-form decisions.
    full_w: NonZero<u32>,
    /// Full image height, kept for canonical-form decisions.
    full_h: NonZero<u32>,
}

/// Spec-mandated evaluation failures. Every variant maps to a 400.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "the server names the refusal of each in a `match` with no \
              wildcard arm, so that one added here does not compile there \
              without a refusal of its own. No crate here is published."
)]
#[expect(
    clippy::module_name_repetitions,
    reason = "the `<Module>Error` convention, and the alternative is worse here \
          rather than merely different: five modules each own an error \
          type, so renaming them all to `Error` would produce five types \
          of that name that cannot be imported into one scope without \
          aliases at every call site. The path already disambiguates; the \
          name is what appears in a caller's `match`."
)]
pub enum EvalError {
    /// Region entirely outside the image, or zero-pixel after clipping —
    /// 400.
    RegionOutOfBounds,
    /// Non-`^` size larger than the extracted region — 400.
    UpscaleWithoutFlag,
    /// Scaled dimensions below 1 pixel — 400.
    BelowOnePixel,
    /// Scaled dimensions above `maxWidth`/`maxHeight`/`maxArea` — 400.
    ExceedsLimits,
}

impl EvalError {
    /// What is wrong, in words.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::RegionOutOfBounds => "region is outside the image bounds",
            Self::UpscaleWithoutFlag => {
                "requested size exceeds the extracted region (use the ^ prefix)"
            }
            Self::BelowOnePixel => "scaled size is below one pixel",
            Self::ExceedsLimits => "scaled size exceeds the published limits",
        }
    }
}

impl fmt::Display for EvalError {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Error for EvalError {}

/// The quality that names the picture `asked` gives of a master of this
/// `layout`: `default` where it is the one the master is served in unasked
/// (Image API 3.0 §4.8, 2.1 §4.7).
const fn canonical_quality(asked: Quality, layout: Layout) -> Quality {
    match (asked, layout) {
        (Quality::Default | Quality::Color, _) | (Quality::Gray, Layout::Gray8) => Quality::Default,
        (Quality::Gray, Layout::Rgb8) => Quality::Gray,
        (Quality::Bitonal, _) => Quality::Bitonal,
    }
}

/// Evaluate a request against an image's full dimensions, the layout it is
/// decoded to and the deployment limits.
///
/// # Errors
///
/// Every [`EvalError`] maps to HTTP 400 per the spec's region/size rules.
#[inline]
pub fn evaluate(
    request: &ImageRequest,
    full_w: NonZero<u32>,
    full_h: NonZero<u32>,
    layout: Layout,
    limits: Limits,
) -> Result<Plan, EvalError> {
    let crop = resolve_region(request.region, full_w, full_h)?;
    let bounds = Bounds::from(limits);
    let (width, height, upscales) = resolve_size(request.size, crop.width, crop.height, bounds)?;
    let (out_w, out_h) = NonZero::new(width)
        .zip(NonZero::new(height))
        .ok_or(EvalError::BelowOnePixel)?;
    if !limits.admit(width, height) {
        return Err(EvalError::ExceedsLimits);
    }
    Ok(Plan {
        crop,
        out_w,
        out_h,
        mirror: request.rotation.mirror,
        degrees: request.rotation.degrees % 360.0,
        quality: request.quality,
        format: request.format,
        upscales,
        is_largest: (width, height) == best_fit(crop.width, crop.height, upscales, bounds),
        canonical_quality: canonical_quality(request.quality, layout),
        full_w,
        full_h,
    })
}

/// Turn a parsed region into pixel coordinates against the full image,
/// clipping to the image bounds as the spec requires.
///
/// # Errors
///
/// [`EvalError::RegionOutOfBounds`] when the region lies entirely
/// outside the image, or rounds to no pixels, which is a 400 rather than
/// an empty result.
fn resolve_region(
    region: Region,
    full_w: NonZero<u32>,
    full_h: NonZero<u32>,
) -> Result<CropRect, EvalError> {
    let clip_region = |x: u32, y: u32, width: u32, height: u32| {
        clipped(x, width, full_w)
            .zip(clipped(y, height, full_h))
            .map(|(clipped_w, clipped_h)| CropRect {
                x,
                y,
                width: clipped_w,
                height: clipped_h,
            })
            .ok_or(EvalError::RegionOutOfBounds)
    };
    match region {
        Region::Full => Ok(CropRect {
            x: 0,
            y: 0,
            width: full_w,
            height: full_h,
        }),
        Region::Square => {
            let side = full_w.min(full_h);
            Ok(CropRect {
                x: full_w.get().saturating_sub(side.get()) / 2,
                y: full_h.get().saturating_sub(side.get()) / 2,
                width: side,
                height: side,
            })
        }
        Region::Pixels {
            x,
            y,
            width,
            height,
        } => clip_region(x, y, width, height),
        Region::Percent {
            x,
            y,
            width,
            height,
        } => clip_region(
            percent_of(x, full_w.get()),
            percent_of(y, full_h.get()),
            percent_of(width, full_w.get()),
            percent_of(height, full_h.get()),
        ),
    }
}

/// Resolve the size parameter against the cropped region.
///
/// Returns `(out_w, out_h, upscales)`, where `upscales` reports whether
/// the result is larger than the region it came from.
///
/// # Errors
///
/// [`EvalError::UpscaleWithoutFlag`] when the result is larger than the
/// region without the `^` flag. Only `w,`, `,h` and `w,h` can ask for
/// that: without the flag `max` and `!w,h` stop at the region's own size
/// and the grammar stops `pct:n` at 100.
fn resolve_size(
    size: Size,
    region_w: NonZero<u32>,
    region_h: NonZero<u32>,
    bounds: Bounds,
) -> Result<(u32, u32, bool), EvalError> {
    let (out_w, out_h) = match size.kind {
        SizeKind::Max => best_fit(region_w, region_h, size.upscale, bounds),
        SizeKind::Confined(width, height) => best_fit(
            region_w,
            region_h,
            size.upscale,
            bounds.narrowed(width, height),
        ),
        SizeKind::Width(width) => (width, in_proportion(region_h.get(), region_w, width)),
        SizeKind::Height(height) => (in_proportion(region_w.get(), region_h, height), height),
        SizeKind::Percent(pct) => (
            percent_of(pct, region_w.get()),
            percent_of(pct, region_h.get()),
        ),
        SizeKind::WidthHeight(width, height) => (width, height),
    };
    let upscales = out_w > region_w.get() || out_h > region_h.get();
    if upscales && !size.upscale {
        return Err(EvalError::UpscaleWithoutFlag);
    }
    Ok((out_w, out_h, upscales))
}

/// What a size stays inside: the deployment's limits, or less of them.
#[derive(Clone, Copy)]
struct Bounds {
    /// The largest width in pixels.
    width: u32,
    /// The largest height in pixels.
    height: u32,
    /// The largest area in pixels.
    area: u64,
}

impl From<Limits> for Bounds {
    fn from(limits: Limits) -> Self {
        Self {
            width: limits.width(),
            height: limits.height(),
            area: limits.area(),
        }
    }
}

impl Bounds {
    /// These bounds with neither side past `width` × `height`.
    fn narrowed(self, width: u32, height: u32) -> Self {
        Self {
            width: self.width.min(width),
            height: self.height.min(height),
            ..self
        }
    }
}

/// The largest size inside `bounds` that keeps the region's aspect ratio,
/// and that is no larger than the region unless it may `upscale`.
///
/// Each side goes to the nearest pixel, or both go down where the nearest
/// ones pass the area. Neither is less than one pixel, so neither is longer
/// than the area.
fn best_fit(
    region_w: NonZero<u32>,
    region_h: NonZero<u32>,
    upscale: bool,
    bounds: Bounds,
) -> (u32, u32) {
    let within = if upscale {
        bounds
    } else {
        bounds.narrowed(region_w.get(), region_h.get())
    };
    let area = within.area.to_f64().unwrap_or(f64::MAX);
    let fit = |rounding: Rounding| {
        let side = |bound: u32, along: NonZero<u32>, other_bound: u32, across: NonZero<u32>| {
            let by_area = (area * f64::from(along.get()) / f64::from(across.get())).sqrt();
            bound
                .min(rounding.scaled(other_bound, across, along.get()))
                .min(rounding.whole(by_area.min(area)))
                .max(1)
        };
        (
            side(within.width, region_w, within.height, region_h),
            side(within.height, region_h, within.width, region_w),
        )
    };
    let (out_w, out_h) = fit(Rounding::Nearest);
    if pixel_count(out_w, out_h) > within.area {
        fit(Rounding::Down)
    } else {
        (out_w, out_h)
    }
}

impl Plan {
    /// Whether the extracted region is the entire image.
    #[must_use = "this only compares the region with the image, and has no other effect"]
    #[inline]
    pub const fn is_full_region(&self) -> bool {
        self.crop.x == 0
            && self.crop.y == 0
            && self.crop.width.get() == self.full_w.get()
            && self.crop.height.get() == self.full_h.get()
    }

    /// Whether the output is what `max` gives for this region.
    pub(crate) const fn is_max(&self) -> bool {
        self.is_largest && !self.upscales
    }

    /// Whether the output height is the one `w,` gives for the output width.
    pub(crate) fn keeps_aspect(&self) -> bool {
        self.out_h.get() == in_proportion(self.crop.height.get(), self.crop.width, self.out_w.get())
    }

    /// The canonical request path (region/size/rotation/quality.format)
    /// per the spec's canonical-form rules, used for the `Link
    /// rel="canonical"` header.
    #[must_use = "this only writes the path as text: no `Link` header is set from it here"]
    #[inline]
    pub fn canonical_path(&self) -> String {
        let kind = if self.is_largest {
            SizeKind::Max
        } else {
            SizeKind::WidthHeight(self.out_w.get(), self.out_h.get())
        };
        self.path_with_size(&Size::new(self.upscales, kind).to_string())
    }

    /// The canonical path around a size already spelled: the two API
    /// versions differ in that segment alone.
    pub(crate) fn path_with_size(&self, size: &str) -> String {
        let region = if self.is_full_region() {
            Region::Full
        } else {
            Region::Pixels {
                x: self.crop.x,
                y: self.crop.y,
                width: self.crop.width.get(),
                height: self.crop.height.get(),
            }
        };
        let rotation = Rotation::new(self.mirror, self.degrees);
        format!(
            "{region}/{size}/{rotation}/{}.{}",
            self.canonical_quality, self.format
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        codec::tests::nonzero,
        grammar::{Format, ParseError},
    };

    const LIMITS: Limits = limits_of(10_000, 10_000, 100_000_000);

    /// [`Limits`] of literal numbers, none of them zero.
    const fn limits_of(width: u32, height: u32, area: u64) -> Limits {
        Limits::new(
            NonZero::new(width).expect("a width"),
            NonZero::new(height).expect("a height"),
            NonZero::new(area).expect("an area"),
        )
    }

    /// The width and height of a plan's output.
    fn output(plan: &Plan) -> (u32, u32) {
        (plan.out_w.get(), plan.out_h.get())
    }

    /// Evaluate a request path against an image `width` × `height`.
    ///
    /// # Errors
    ///
    /// The path does not parse. The evaluation's own refusal is the inner
    /// result, which is what the tests are about.
    fn eval(path: &str, width: u32, height: u32) -> Result<Result<Plan, EvalError>, ParseError> {
        Ok(evaluate(
            &ImageRequest::parse(path)?,
            nonzero(width),
            nonzero(height),
            Layout::Rgb8,
            LIMITS,
        ))
    }

    /// Every image up to 120×120 with every third width up to its own, as
    /// `(image_w, image_h, width)`.
    fn small_images_and_widths() -> impl Iterator<Item = (u32, u32, u32)> {
        (1..=120).flat_map(|image_w| {
            (1..=120).flat_map(move |image_h| {
                (1..=image_w)
                    .step_by(3)
                    .map(move |width| (image_w, image_h, width))
            })
        })
    }

    /// The size a `size` parameter gives the whole of an image `width` ×
    /// `height`.
    ///
    /// # Errors
    ///
    /// As [`eval`]'s.
    fn size_of(
        size: &str,
        width: u32,
        height: u32,
    ) -> Result<Result<(u32, u32), EvalError>, ParseError> {
        let evaluated = eval(&format!("full/{size}/0/default.jpg"), width, height)?;
        Ok(evaluated.map(|plan| output(&plan)))
    }

    #[test]
    fn full_max_is_identity_under_limits() {
        let plan = eval("full/max/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(
            plan.crop,
            CropRect {
                x: 0,
                y: 0,
                width: nonzero(6000),
                height: nonzero(4000)
            }
        );
        assert_eq!(output(&plan), (6000, 4000));
        assert!(!plan.upscales);
        assert_eq!(plan.canonical_path(), "full/max/0/default.jpg");
    }

    #[test]
    fn max_respects_area_limit() {
        // 20k×20k image: maxArea 100M forces scale sqrt(100e6/400e6)=0.5.
        let limits = limits_of(20_000, 20_000, 100_000_000);
        let request = ImageRequest::parse("full/max/0/default.jpg").expect("the request parses");
        let plan = evaluate(
            &request,
            nonzero(20_000),
            nonzero(20_000),
            Layout::Rgb8,
            limits,
        )
        .expect("the request evaluates");
        assert_eq!(output(&plan), (10_000, 10_000));
    }

    #[test]
    fn max_respects_the_height_limit() {
        let limits = limits_of(10_000, 1000, 100_000_000);
        let request = ImageRequest::parse("full/max/0/default.jpg").expect("the request parses");
        let plan = evaluate(&request, nonzero(6000), nonzero(4000), Layout::Rgb8, limits)
            .expect("the request evaluates");
        assert_eq!(output(&plan), (1500, 1000));
    }

    #[test]
    fn a_size_at_a_limit_is_served_and_one_past_it_is_refused() {
        let limits = limits_of(100, 80, 6000);
        for (size, expected) in [
            ("100,60", Ok((100, 60))),
            ("75,80", Ok((75, 80))),
            // One limit passed at a time: width, height, area.
            ("101,1", Err(EvalError::ExceedsLimits)),
            ("1,81", Err(EvalError::ExceedsLimits)),
            ("100,61", Err(EvalError::ExceedsLimits)),
        ] {
            let request = ImageRequest::parse(&format!("full/{size}/0/default.jpg"))
                .expect("the request parses");
            assert_eq!(
                evaluate(&request, nonzero(1000), nonzero(1000), Layout::Rgb8, limits)
                    .map(|plan| output(&plan)),
                expected,
                "{size}"
            );
        }
    }

    #[test]
    fn square_centers() {
        let plan = eval("square/max/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(
            plan.crop,
            CropRect {
                x: 1000,
                y: 0,
                width: nonzero(4000),
                height: nonzero(4000)
            }
        );
        // Portrait, with an odd pixel left over: it goes below the crop.
        let portrait = eval("square/max/0/default.jpg", 400, 605)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(
            portrait.crop,
            CropRect {
                x: 0,
                y: 102,
                width: nonzero(400),
                height: nonzero(400)
            }
        );
    }

    #[test]
    fn region_clips_at_edges() {
        let plan = eval("5000,3000,2000,2000/max/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(
            plan.crop,
            CropRect {
                x: 5000,
                y: 3000,
                width: nonzero(1000),
                height: nonzero(1000)
            }
        );
        // Canonical region is the clipped rectangle.
        assert!(plan.canonical_path().starts_with("5000,3000,1000,1000/"));
    }

    #[test]
    fn region_outside_is_400() {
        assert_eq!(
            eval("6000,0,10,10/max/0/default.jpg", 6000, 4000),
            Ok(Err(EvalError::RegionOutOfBounds))
        );
        assert_eq!(
            eval("0,4000,10,10/max/0/default.jpg", 6000, 4000),
            Ok(Err(EvalError::RegionOutOfBounds))
        );
        // pct x/y at or past 100 is rejected at parse time (grammar), so
        // the closest evaluation-level case is a tiny region that rounds
        // to zero pixels, on either axis:
        for region in ["pct:0,0,0.001,50", "pct:0,0,50,0.001"] {
            assert_eq!(
                eval(&format!("{region}/max/0/default.jpg"), 60, 40),
                Ok(Err(EvalError::RegionOutOfBounds)),
                "{region}"
            );
        }
    }

    #[test]
    fn clipped_refuses_a_run_with_no_pixels_left() {
        let full = nonzero(10);
        assert_eq!(clipped(4, 9, full), Some(nonzero(6)));
        assert_eq!(clipped(4, 5, full), Some(nonzero(5)));
        assert_eq!(clipped(4, 0, full), None, "no length");
        assert_eq!(clipped(10, 1, full), None, "at the edge");
        assert_eq!(clipped(11, 1, full), None, "past the edge");
    }

    #[test]
    fn percent_region_resolves() {
        let plan = eval("pct:25,25,50,50/max/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(
            plan.crop,
            CropRect {
                x: 1500,
                y: 1000,
                width: nonzero(3000),
                height: nonzero(2000)
            }
        );
    }

    #[test]
    fn width_scales_aspect() {
        let plan = eval("full/300,/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(output(&plan), (300, 200));
        assert_eq!(plan.canonical_path(), "full/300,200/0/default.jpg");
    }

    #[test]
    fn height_scales_aspect() {
        let plan = eval("full/,200/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(output(&plan), (300, 200));
        assert_eq!(plan.canonical_path(), "full/300,200/0/default.jpg");
    }

    #[test]
    fn a_half_goes_up_in_w_and_h() {
        assert_eq!(size_of("60,", 88, 11), Ok(Ok((60, 8))));
        assert_eq!(size_of(",60", 11, 88), Ok(Ok((8, 60))));
    }

    #[test]
    fn a_side_in_proportion_is_the_nearest_pixel() {
        let wrong: Vec<_> = small_images_and_widths()
            .filter_map(|(image_w, image_h, width)| {
                let (out_w, out_h) = size_of(&format!("{width},"), image_w, image_h)
                    .expect("the request parses")
                    .ok()?;
                // Twice the pixels between the height and the exact one, in
                // parts of the image's width.
                let doubled = i64::from(out_h) * i64::from(image_w) * 2;
                let past = doubled - i64::from(image_h) * i64::from(out_w) * 2;
                let nearest = -i64::from(image_w) < past && past <= i64::from(image_w);
                (!nearest).then_some((image_w, image_h, out_w, out_h))
            })
            .collect();
        assert!(wrong.is_empty(), "{} cases: {wrong:?}", wrong.len());
    }

    #[test]
    fn a_width_and_its_best_fit_are_one_size() {
        let unlike: Vec<_> = small_images_and_widths()
            .filter_map(|(image_w, image_h, width)| {
                let by_width = size_of(&format!("{width},"), image_w, image_h)
                    .expect("the request parses")
                    .ok()?;
                let fit = size_of(&format!("!{width},{image_h}"), image_w, image_h);
                (fit != Ok(Ok(by_width))).then_some((image_w, image_h, by_width, fit))
            })
            .collect();
        assert!(unlike.is_empty(), "{} cases: {unlike:?}", unlike.len());
    }

    #[test]
    fn a_side_in_proportion_stops_at_the_largest_u32() {
        let limits = limits_of(u32::MAX, u32::MAX, u64::MAX);
        let request = ImageRequest::parse("full/^2,/0/default.jpg").expect("the request parses");
        let plan = evaluate(
            &request,
            nonzero(1),
            nonzero(4_000_000_000),
            Layout::Rgb8,
            limits,
        )
        .expect("the request evaluates");
        assert_eq!(output(&plan), (2, u32::MAX));
    }

    #[test]
    fn upscale_without_flag_is_400() {
        // `w,h` is refused for either side alone.
        for size in ["7000,", ",5000", "7000,5000", "7000,4000", "6000,5000"] {
            assert_eq!(
                eval(&format!("full/{size}/0/default.jpg"), 6000, 4000),
                Ok(Err(EvalError::UpscaleWithoutFlag)),
                "{size}"
            );
        }
    }

    #[test]
    fn the_region_at_its_own_size_is_not_an_upscale() {
        for size in ["6000,", ",4000", "6000,4000", "pct:100", "^6000,4000"] {
            let plan = eval(&format!("full/{size}/0/default.jpg"), 6000, 4000)
                .expect("the request parses")
                .expect("the request evaluates");
            assert_eq!(output(&plan), (6000, 4000), "{size}");
            assert!(!plan.upscales, "{size}");
        }
    }

    #[test]
    fn upscale_with_flag_works() {
        let plan = eval("full/^7500,/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(output(&plan), (7500, 5000));
        assert!(plan.upscales);
        assert_eq!(plan.canonical_path(), "full/^7500,5000/0/default.jpg");
        // Larger on one side only is an upscale too.
        for size in ["^7500,100", "^100,5000"] {
            let distorted = eval(&format!("full/{size}/0/default.jpg"), 6000, 4000)
                .expect("the request parses")
                .expect("the request evaluates");
            assert!(distorted.upscales, "{size}");
        }
    }

    #[test]
    fn upscale_beyond_limits_is_400() {
        assert_eq!(
            eval("full/^20000,/0/default.jpg", 6000, 4000),
            Ok(Err(EvalError::ExceedsLimits))
        );
    }

    #[test]
    fn caret_max_scales_to_limits() {
        let plan = eval("full/^max/0/default.jpg", 500, 250)
            .expect("the request parses")
            .expect("the request evaluates");
        // Fit: width 10000/500=20, height 10000/250=40, area sqrt(1e8/125e3)≈28.28 →
        // 20.
        assert_eq!(output(&plan), (10_000, 5_000));
        assert!(plan.upscales);
        assert_eq!(plan.canonical_path(), "full/^max/0/default.jpg");
    }

    #[test]
    fn confined_fits_inside_box() {
        let plan = eval("full/!300,300/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(output(&plan), (300, 200));
        // A box larger than the region on both axes: the region at its
        // own size, not an upscale.
        let whole = eval("full/!9000,9000/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(output(&whole), (6000, 4000));
        assert!(!whole.upscales);
        // Larger on one axis only: the other axis bounds the fit.
        let wide = eval("full/!9000,100/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(output(&wide), (150, 100));
        assert!(!wide.upscales);
        // With ^ it scales up to the box.
        let enlarged = eval("full/^!9000,9000/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(output(&enlarged), (9000, 6000));
        assert!(enlarged.upscales);
    }

    #[test]
    fn the_limits_bound_every_best_fit() {
        for ((region_w, region_h), (width, height, area), size, expected) in [
            (
                (8192, 8192),
                (1000, 1000, 32 * 1024 * 1024),
                "!2000,2000",
                (1000, 1000),
            ),
            (
                (8192, 8192),
                (1000, 1000, 32 * 1024 * 1024),
                "^!2000,2000",
                (1000, 1000),
            ),
            (
                (20_000, 20_000),
                (10_000, 10_000, 100_000_000),
                "!15000,15000",
                (10_000, 10_000),
            ),
            (
                (20_000, 20_000),
                (10_000, 10_000, 100_000_000),
                "^!30000,30000",
                (10_000, 10_000),
            ),
            (
                (6000, 4000),
                (1000, 10_000, 100_000_000),
                "max",
                (1000, 667),
            ),
            (
                (3000, 2000),
                (10_000, 10_000, 1_000_000),
                "max",
                (1225, 816),
            ),
            ((10, 10), (100, 100, 31), "^max", (5, 5)),
            (
                (1000, 333),
                (10_000, 10_000, 100_000_000),
                "!100,100",
                (100, 33),
            ),
        ] {
            let limits = limits_of(width, height, area);
            let request = ImageRequest::parse(&format!("full/{size}/0/default.jpg"))
                .expect("the request parses");
            assert_eq!(
                evaluate(
                    &request,
                    nonzero(region_w),
                    nonzero(region_h),
                    Layout::Rgb8,
                    limits
                )
                .map(|plan| output(&plan)),
                Ok(expected),
                "{size} of {region_w}x{region_h}"
            );
        }
    }

    #[test]
    fn the_canonical_size_is_read_from_the_result() {
        for ((width, height), size, canonical) in [
            ((1024, 768), "1024,768", "max"),
            ((1024, 768), "1024,", "max"),
            ((1024, 768), "pct:100", "max"),
            ((1024, 768), "^1024,768", "max"),
            ((1024, 768), "!2000,2000", "max"),
            ((1024, 768), "512,", "512,384"),
            ((500, 250), "^10000,5000", "^max"),
        ] {
            let plan = eval(&format!("full/{size}/0/default.jpg"), width, height)
                .expect("the request parses")
                .expect("the request evaluates");
            assert_eq!(
                plan.canonical_path(),
                format!("full/{canonical}/0/default.jpg"),
                "{size}"
            );
        }
    }

    #[test]
    fn a_best_fit_may_fill_the_whole_area() {
        let limits = limits_of(10_000, 10_000, 12);
        let request = ImageRequest::parse("full/max/0/default.jpg").expect("the request parses");
        // 4.40 x 2.73: the nearest pixels are the 12 allowed, one side
        // rounded up.
        let plan = evaluate(&request, nonzero(1000), nonzero(620), Layout::Rgb8, limits)
            .expect("the request evaluates");
        assert_eq!(output(&plan), (4, 3));
    }

    #[test]
    fn a_side_in_proportion_goes_down_where_the_nearest_passes_the_area() {
        let request = ImageRequest::parse("full/max/0/default.jpg").expect("the request parses");
        // Three pixels by 1.6: the nearest are 6, one past the area.
        for ((region_w, region_h), (width, height), expected) in
            [((15, 8), (3, 10), (3, 1)), ((8, 15), (10, 3), (1, 3))]
        {
            let limits = limits_of(width, height, 5);
            assert_eq!(
                evaluate(
                    &request,
                    nonzero(region_w),
                    nonzero(region_h),
                    Layout::Rgb8,
                    limits
                )
                .map(|plan| output(&plan)),
                Ok(expected),
                "{region_w}x{region_h}"
            );
        }
    }

    #[test]
    fn a_best_fit_is_never_less_than_one_pixel() {
        for ((region_w, region_h), area, size, expected) in [
            ((100_000, 10), 100_000_000, "!100,100", (100, 1)),
            ((10, 100_000), 100_000_000, "!100,100", (1, 100)),
            // The one-pixel side leaves the other the whole area.
            ((1000, 1), 10, "max", (10, 1)),
            ((1, 1000), 10, "max", (1, 10)),
        ] {
            let limits = limits_of(10_000, 10_000, area);
            let request = ImageRequest::parse(&format!("full/{size}/0/default.jpg"))
                .expect("the request parses");
            assert_eq!(
                evaluate(
                    &request,
                    nonzero(region_w),
                    nonzero(region_h),
                    Layout::Rgb8,
                    limits
                )
                .map(|plan| output(&plan)),
                Ok(expected),
                "{size} of {region_w}x{region_h}"
            );
        }
    }

    #[test]
    fn percent_size() {
        let plan = eval("full/pct:50/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(output(&plan), (3000, 2000));
        let enlarged = eval("full/^pct:150/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(output(&enlarged), (9000, 6000));
    }

    #[test]
    fn below_one_pixel_is_400() {
        // Both sides, then one side at a time.
        for (size, width, height) in [("pct:0.001", 600, 400), ("1,", 4000, 10), (",1", 10, 4000)] {
            assert_eq!(
                eval(&format!("full/{size}/0/default.jpg"), width, height),
                Ok(Err(EvalError::BelowOnePixel)),
                "{size}"
            );
        }
    }

    #[test]
    fn only_the_whole_image_is_the_full_region() {
        for (region, canonical) in [
            ("0,0,600,400", "full"),
            ("0,0,600,300", "0,0,600,300"),
            ("0,0,500,400", "0,0,500,400"),
            ("0,100,600,300", "0,100,600,300"),
            ("100,0,500,400", "100,0,500,400"),
        ] {
            let plan = eval(&format!("{region}/max/0/default.jpg"), 600, 400)
                .expect("the request parses")
                .expect("the request evaluates");
            assert_eq!(
                plan.canonical_path(),
                format!("{canonical}/max/0/default.jpg")
            );
        }
    }

    #[test]
    fn each_refusal_says_what_was_wrong() {
        for (refusal, message) in [
            (
                EvalError::RegionOutOfBounds,
                "region is outside the image bounds",
            ),
            (
                EvalError::UpscaleWithoutFlag,
                "requested size exceeds the extracted region (use the ^ prefix)",
            ),
            (EvalError::BelowOnePixel, "scaled size is below one pixel"),
            (
                EvalError::ExceedsLimits,
                "scaled size exceeds the published limits",
            ),
        ] {
            assert_eq!(refusal.to_string(), message);
        }
    }

    #[test]
    fn distorted_wh_allowed() {
        let plan = eval("full/300,300/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(output(&plan), (300, 300));
    }

    #[test]
    fn rotation_normalized() {
        let plan = eval("full/max/360/default.jpg", 600, 400)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(plan.degrees.to_bits(), 0.0_f64.to_bits());
        assert_eq!(plan.canonical_path(), "full/max/0/default.jpg");
        let mirrored = eval("full/max/!90/default.jpg", 600, 400)
            .expect("the request parses")
            .expect("the request evaluates");
        assert!(mirrored.mirror);
        assert_eq!(mirrored.canonical_path(), "full/max/!90/default.jpg");
    }

    #[test]
    fn canonical_keeps_quality_and_format() {
        let plan = eval("square/!100,100/270/bitonal.png", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!(plan.format, Format::Png);
        assert_eq!(
            plan.canonical_path(),
            "1000,0,4000,4000/100,100/270/bitonal.png"
        );
    }
}
