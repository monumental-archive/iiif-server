// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Request evaluation: a parsed [`ImageRequest`] plus concrete image
//! dimensions and deployment limits become an executable [`Plan`] — or a
//! spec-mandated error.
//!
//! All the dimension-dependent rules the grammar could not check live here.

#![expect(
    clippy::pattern_type_mismatch,
    reason = "these matches use default binding modes on a `&self` receiver, \
          which is the edition-2021/2024 idiom. The fix does not \
          compile as written: `match *self` on these enums gives \
          `error[E0507]: cannot move out of `self` as enum variant `Io` \
          which is behind a shared reference`, because the payloads are \
          not `Copy`. What satisfies the lint is `ref` bindings — the \
          pre-2018 style default binding modes were introduced to \
          remove — so this is a case where conforming would move the \
          code backwards."
)]

use core::{error::Error, fmt};

use num_traits::cast::ToPrimitive as _;

use crate::{
    grammar::{Format, ImageRequest, Quality, Region, Rotation, Size, SizeKind},
    image::pixel_count,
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
#[expect(
    clippy::float_arithmetic,
    reason = "Image API 3.0 §4.1, Region, and §4.2, Size: the values of `pct:` \
              are percentages, written as floating point numbers."
)]
fn percent_of(percent: f64, length: u32) -> u32 {
    round_u32(percent / 100.0_f64 * f64::from(length))
}

/// `length` pixels from `start`, cut at the image's edge, or `None` when
/// that leaves none.
fn clipped(start: u32, length: u32, full: u32) -> Option<u32> {
    full.checked_sub(start)
        .map(|room| length.min(room))
        .filter(|&left| left > 0)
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
    pub width: u32,
    /// Height in full-resolution pixels.
    pub height: u32,
}

/// A fully evaluated request: everything the pipeline needs, nothing the
/// client sent left uninterpreted.
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::partial_pub_fields,
    reason = "the public fields are the plan a caller acts on; the three \
              private ones are canonical-form bookkeeping that only \
              `canonical_path` reads. Making those public would invite a \
              caller to depend on how the spelling is reproduced."
)]
pub struct Plan {
    /// Region to extract, clipped, in full-resolution pixels.
    pub crop: CropRect,
    /// Output dimensions after scaling (before rotation swaps them).
    pub out_w: u32,
    /// Output height after scaling (before rotation swaps them).
    pub out_h: u32,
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
    /// Whether the size parameter was a `max` form — canonical spelling
    /// keeps `max` rather than `w,h`.
    ///
    /// This and the two below are deliberately private: they are the
    /// canonical-form bookkeeping `canonical_path` reads, not part of the
    /// plan a caller acts on. `partial_pub_fields` is expected on the
    /// struct for that reason.
    size_was_max: bool,
    /// Full image width, kept for canonical-form decisions.
    full_w: u32,
    /// Full image height, kept for canonical-form decisions.
    full_h: u32,
}

/// Spec-mandated evaluation failures and their HTTP statuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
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
    /// The HTTP status the spec assigns to every evaluation failure.
    pub const HTTP_STATUS: u16 = 400;
}

impl fmt::Display for EvalError {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::RegionOutOfBounds => "region is outside the image bounds",
            Self::UpscaleWithoutFlag => {
                "requested size exceeds the extracted region (use the ^ prefix)"
            }
            Self::BelowOnePixel => "scaled size is below one pixel",
            Self::ExceedsLimits => "scaled size exceeds the published limits",
        };
        f.write_str(msg)
    }
}

#[expect(
    clippy::missing_trait_methods,
    reason = "unsatisfiable on stable, measured with rustc rather than argued: \
              `provide` is E0658 `error_generic_member_access`, and \
              `type_id` is E0658 `error_type_id` — \"this is memory-unsafe \
              to override in user code\". `source` is implemented where \
              this type has one; `description` and `cause` are deprecated \
              and are left to the standard library's own implementations."
)]
impl Error for EvalError {}

/// Evaluate a request against an image's full dimensions and the
/// deployment limits.
///
/// # Errors
///
/// Every [`EvalError`] maps to HTTP 400 per the spec's region/size rules.
#[inline]
#[expect(
    clippy::modulo_arithmetic,
    reason = "rotation normalisation: degrees are `0..=360` by the \
              grammar, so `% 360.0` folds the single wrap-around value \
              and cannot see a negative operand."
)]
#[expect(
    clippy::float_arithmetic,
    reason = "Image API 3.0 §4.3, Rotation: degrees are a floating point \
              number, and 360 is the same turn as 0."
)]
pub fn evaluate(
    request: &ImageRequest,
    full_w: u32,
    full_h: u32,
    limits: Limits,
) -> Result<Plan, EvalError> {
    let crop = resolve_region(request.region, full_w, full_h)?;
    let (out_w, out_h, upscales) = resolve_size(request.size, crop.width, crop.height, limits)?;
    if out_w == 0 || out_h == 0 {
        return Err(EvalError::BelowOnePixel);
    }
    if out_w > limits.width || out_h > limits.height || pixel_count(out_w, out_h) > limits.area {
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
        size_was_max: matches!(request.size.kind, SizeKind::Max),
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
#[expect(
    clippy::integer_division,
    clippy::integer_division_remainder_used,
    reason = "`square` centres the crop: an odd leftover pixel has to go \
              to one side, and the spec does not say which, so truncation \
              picks and stays consistent."
)]
fn resolve_region(region: Region, full_w: u32, full_h: u32) -> Result<CropRect, EvalError> {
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
                x: full_w.saturating_sub(side) / 2,
                y: full_h.saturating_sub(side) / 2,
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
            percent_of(x, full_w),
            percent_of(y, full_h),
            percent_of(width, full_w),
            percent_of(height, full_h),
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
#[expect(
    clippy::float_arithmetic,
    reason = "Image API 3.0 §4.2, Size: every form that keeps the aspect ratio \
              scales both sides by one ratio, which is rarely whole."
)]
fn resolve_size(
    size: Size,
    region_w: u32,
    region_h: u32,
    limits: Limits,
) -> Result<(u32, u32, bool), EvalError> {
    let rw = f64::from(region_w);
    let rh = f64::from(region_h);
    let (out_w, out_h) = match size.kind {
        SizeKind::Max => {
            let fit = limit_fit_scale(rw, rh, limits);
            let scale = if size.upscale { fit } else { fit.min(1.0) };
            // Floor under the cap so rounding can never push past a limit.
            (
                floor_u32((rw * scale).max(1.0)),
                floor_u32((rh * scale).max(1.0)),
            )
        }
        SizeKind::Width(width) => {
            let scale = f64::from(width) / rw;
            (width, round_u32(rh * scale))
        }
        SizeKind::Height(height) => {
            let scale = f64::from(height) / rh;
            (round_u32(rw * scale), height)
        }
        SizeKind::Percent(pct) => (percent_of(pct, region_w), percent_of(pct, region_h)),
        SizeKind::WidthHeight(width, height) => (width, height),
        SizeKind::Confined(width, height) => {
            let fit = (f64::from(width) / rw).min(f64::from(height) / rh);
            // Image API 3.0, section 4.2: without `^` the image is "as
            // large as possible but not larger than the extracted region".
            // The box is a bound, not a requested size, so one larger than
            // the region yields the region at its own size.
            let scale = if size.upscale { fit } else { fit.min(1.0) };
            (round_u32(rw * scale), round_u32(rh * scale))
        }
    };
    let upscales = out_w > region_w || out_h > region_h;
    if upscales && !size.upscale {
        return Err(EvalError::UpscaleWithoutFlag);
    }
    Ok((out_w, out_h, upscales))
}

/// The largest scale of `rw`×`rh` that stays inside every limit.
#[expect(
    clippy::float_arithmetic,
    reason = "Image API 3.0 §4.2, Size: `max` is the largest size inside \
              `maxWidth`, `maxHeight` and `maxArea`, and the area limit \
              bounds the scale by a square root."
)]
fn limit_fit_scale(rw: f64, rh: f64, limits: Limits) -> f64 {
    let by_width = f64::from(limits.width) / rw;
    let by_height = f64::from(limits.height) / rh;
    let by_area = (limits.area.to_f64().unwrap_or(f64::MAX) / (rw * rh)).sqrt();
    by_width.min(by_height).min(by_area)
}

impl Plan {
    /// Whether the extracted region is the entire image.
    #[must_use]
    #[inline]
    pub const fn is_full_region(&self) -> bool {
        self.crop.x == 0
            && self.crop.y == 0
            && self.crop.width == self.full_w
            && self.crop.height == self.full_h
    }

    /// The canonical request path (region/size/rotation/quality.format)
    /// per the spec's canonical-form rules, used for the `Link
    /// rel="canonical"` header.
    #[must_use]
    #[inline]
    pub fn canonical_path(&self) -> String {
        let region = if self.is_full_region() {
            "full".to_owned()
        } else {
            format!(
                "{},{},{},{}",
                self.crop.x, self.crop.y, self.crop.width, self.crop.height
            )
        };
        let size = match (self.size_was_max, self.upscales) {
            (true, false) => "max".to_owned(),
            (true, true) => "^max".to_owned(),
            (false, false) => format!("{},{}", self.out_w, self.out_h),
            (false, true) => format!("^{},{}", self.out_w, self.out_h),
        };
        let rotation = Rotation {
            mirror: self.mirror,
            degrees: self.degrees,
        };
        format!(
            "{region}/{size}/{rotation}/{}.{}",
            self.quality, self.format
        )
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::missing_panics_doc,
        reason = "a test's panic is its failure signal"
    )]

    use super::*;
    use crate::grammar::{Format, ParseError};

    const LIMITS: Limits = Limits {
        width: 10_000,
        height: 10_000,
        area: 100_000_000,
    };

    /// Evaluate a request path against an image `width` × `height`.
    ///
    /// # Errors
    ///
    /// The path does not parse. The evaluation's own refusal is the inner
    /// result, which is what the tests are about.
    fn eval(path: &str, width: u32, height: u32) -> Result<Result<Plan, EvalError>, ParseError> {
        Ok(evaluate(&ImageRequest::parse(path)?, width, height, LIMITS))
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
                width: 6000,
                height: 4000
            }
        );
        assert_eq!((plan.out_w, plan.out_h), (6000, 4000));
        assert!(!plan.upscales);
        assert_eq!(plan.canonical_path(), "full/max/0/default.jpg");
    }

    #[test]
    fn max_respects_area_limit() {
        // 20k×20k image: maxArea 100M forces scale sqrt(100e6/400e6)=0.5.
        let limits = Limits {
            width: 20_000,
            height: 20_000,
            area: 100_000_000,
        };
        let request = ImageRequest::parse("full/max/0/default.jpg").expect("the request parses");
        let plan = evaluate(&request, 20_000, 20_000, limits).expect("the request evaluates");
        assert_eq!((plan.out_w, plan.out_h), (10_000, 10_000));
    }

    #[test]
    fn max_respects_the_height_limit() {
        let limits = Limits {
            width: 10_000,
            height: 1000,
            area: 100_000_000,
        };
        let request = ImageRequest::parse("full/max/0/default.jpg").expect("the request parses");
        let plan = evaluate(&request, 6000, 4000, limits).expect("the request evaluates");
        assert_eq!((plan.out_w, plan.out_h), (1500, 1000));
    }

    #[test]
    fn a_size_at_a_limit_is_served_and_one_past_it_is_refused() {
        let limits = Limits {
            width: 100,
            height: 80,
            area: 6000,
        };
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
                evaluate(&request, 1000, 1000, limits).map(|plan| (plan.out_w, plan.out_h)),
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
                width: 4000,
                height: 4000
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
                width: 400,
                height: 400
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
                width: 1000,
                height: 1000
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
        assert_eq!(clipped(4, 9, 10), Some(6));
        assert_eq!(clipped(4, 5, 10), Some(5));
        assert_eq!(clipped(4, 0, 10), None, "no length");
        assert_eq!(clipped(10, 1, 10), None, "at the edge");
        assert_eq!(clipped(11, 1, 10), None, "past the edge");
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
                width: 3000,
                height: 2000
            }
        );
    }

    #[test]
    fn width_scales_aspect() {
        let plan = eval("full/300,/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!((plan.out_w, plan.out_h), (300, 200));
        assert_eq!(plan.canonical_path(), "full/300,200/0/default.jpg");
    }

    #[test]
    fn height_scales_aspect() {
        let plan = eval("full/,200/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!((plan.out_w, plan.out_h), (300, 200));
        assert_eq!(plan.canonical_path(), "full/300,200/0/default.jpg");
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
            assert_eq!((plan.out_w, plan.out_h), (6000, 4000), "{size}");
            assert!(!plan.upscales, "{size}");
        }
    }

    #[test]
    fn upscale_with_flag_works() {
        let plan = eval("full/^7500,/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!((plan.out_w, plan.out_h), (7500, 5000));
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
        assert_eq!((plan.out_w, plan.out_h), (10_000, 5_000));
        assert!(plan.upscales);
        assert_eq!(plan.canonical_path(), "full/^max/0/default.jpg");
    }

    #[test]
    fn confined_fits_inside_box() {
        let plan = eval("full/!300,300/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!((plan.out_w, plan.out_h), (300, 200));
        // A box larger than the region on both axes: the region at its
        // own size, not an upscale.
        let whole = eval("full/!9000,9000/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!((whole.out_w, whole.out_h), (6000, 4000));
        assert!(!whole.upscales);
        // Larger on one axis only: the other axis bounds the fit.
        let wide = eval("full/!9000,100/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!((wide.out_w, wide.out_h), (150, 100));
        assert!(!wide.upscales);
        // With ^ it scales up to the box.
        let enlarged = eval("full/^!9000,9000/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!((enlarged.out_w, enlarged.out_h), (9000, 6000));
        assert!(enlarged.upscales);
    }

    #[test]
    fn percent_size() {
        let plan = eval("full/pct:50/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!((plan.out_w, plan.out_h), (3000, 2000));
        let enlarged = eval("full/^pct:150/0/default.jpg", 6000, 4000)
            .expect("the request parses")
            .expect("the request evaluates");
        assert_eq!((enlarged.out_w, enlarged.out_h), (9000, 6000));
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
        assert_eq!((plan.out_w, plan.out_h), (300, 300));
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
