// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Plan execution: level selection → region decode → resample → mirror →
//! rotate → quality → encode, the order of Image API 3.0 §4.6. Pure compute; the caller owns threading and
//! backpressure.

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

use fast_image_resize as fir;
use num_traits::cast::ToPrimitive as _;

use crate::{
    codec::{CodecError, Master},
    encode::{EncodeError, encode},
    eval::Plan,
    grammar::Quality,
    image::{Layout, Picture, Raster, RasterError},
};

/// Pipeline failure, split by who caused it.
#[derive(Debug)]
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
pub enum PipelineError {
    /// Decoding the master failed.
    Codec(CodecError),
    /// Encoding the output failed.
    Encode(EncodeError),
    /// Raster geometry/buffer invariant broke.
    Raster(RasterError),
    /// The resize step failed.
    Resize(String),
}

impl fmt::Display for PipelineError {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Codec(err) => write!(f, "{err}"),
            Self::Encode(err) => write!(f, "{err}"),
            Self::Raster(err) => write!(f, "{err}"),
            Self::Resize(msg) => write!(f, "resample failure: {msg}"),
        }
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
impl Error for PipelineError {}

impl From<CodecError> for PipelineError {
    #[inline]
    fn from(err: CodecError) -> Self {
        Self::Codec(err)
    }
}

impl From<EncodeError> for PipelineError {
    #[inline]
    fn from(err: EncodeError) -> Self {
        Self::Encode(err)
    }
}

impl From<RasterError> for PipelineError {
    #[inline]
    fn from(err: RasterError) -> Self {
        Self::Raster(err)
    }
}

/// Execute a plan against an opened master, returning encoded bytes.
///
/// # Errors
///
/// See [`PipelineError`].
#[inline]
#[expect(
    clippy::modulo_arithmetic,
    reason = "selects the quarter-turn fast path; degrees are `0..=360` \
              by the grammar, so the operand cannot be negative."
)]
#[expect(
    clippy::float_arithmetic,
    reason = "Image API 3.0 §4.2, Size, and §4.3, Rotation: the scale from region \
              to output is a ratio, and degrees are a floating point number."
)]
pub fn execute(source: &mut dyn Master, plan: &Plan) -> Result<Vec<u8>, PipelineError> {
    // 1. Decode the crop with enough detail for the output scale; the codec picks
    //    its own cheapest path (pyramid level, reduced- resolution wavelet decode,
    //    or resident raster).
    let needed = f64::from(plan.crop.width) / f64::from(plan.out_w.max(1));
    let decoded = source.decode_crop(plan.crop, needed)?;

    // 2. Resample to the output size.
    let resized = resize(decoded, plan.out_w, plan.out_h)?;

    // 3. Mirror, then rotate.
    let mirrored = if plan.mirror {
        resized.mirror()
    } else {
        resized
    };
    let turned = if plan.degrees % 90.0_f64 == 0.0_f64 {
        Picture::Opaque(mirrored.rotate_quarters((plan.degrees / 90.0_f64).to_u8().unwrap_or(0)))
    } else {
        Picture::Alpha(mirrored.rotate_arbitrary(plan.degrees)?)
    };

    // 4. Quality, of the turned picture: sampling between two pixels of a bitonal
    //    one would make greys.
    let picture = match plan.quality {
        Quality::Default | Quality::Color => turned,
        Quality::Gray => turned.into_gray(),
        Quality::Bitonal => turned.into_bitonal(),
    };

    // 5. Encode.
    Ok(encode(&picture, plan.format)?)
}

/// Resample a raster to exactly `out_w` x `out_h`, Lanczos3 via
/// `fast_image_resize`.
///
/// Returns the input untouched when it is already that size, which is
/// the common `full/max` path.
///
/// # Errors
///
/// [`PipelineError::Resize`] if the resampler rejects the buffer or
/// the target dimensions, and [`PipelineError::Raster`] if what it
/// returns is not a raster of them.
fn resize(raster: Raster, out_w: u32, out_h: u32) -> Result<Raster, PipelineError> {
    if raster.width() == out_w && raster.height() == out_h {
        return Ok(raster);
    }
    let pixel_type = match raster.layout() {
        Layout::Gray8 => fir::PixelType::U8,
        Layout::Rgb8 => fir::PixelType::U8x3,
    };
    let src =
        fir::images::ImageRef::new(raster.width(), raster.height(), raster.data(), pixel_type)
            .map_err(|err| PipelineError::Resize(err.to_string()))?;
    let mut dst = fir::images::Image::new(out_w, out_h, pixel_type);
    let mut resizer = fir::Resizer::new();
    let options = fir::ResizeOptions::new()
        .resize_alg(fir::ResizeAlg::Convolution(fir::FilterType::Lanczos3));
    resizer
        .resize(&src, &mut dst, &options)
        .map_err(|err| PipelineError::Resize(err.to_string()))?;
    Ok(Raster::new(out_w, out_h, raster.layout(), dst.into_vec())?)
}
