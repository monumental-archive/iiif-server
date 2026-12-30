// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Plan execution: level selection → region decode → resample → mirror →
//! rotate → quality → encode, the order of Image API 3.0 §4.6. Pure compute;
//! the caller owns threading and backpressure.

use core::{cell::RefCell, error::Error, fmt};

use fast_image_resize as fir;
use num_traits::cast::ToPrimitive as _;

use crate::{
    codec::{CodecError, Master},
    encode::{EncodeError, encode},
    eval::Plan,
    grammar::Quality,
    image::{Layout, Picture, Raster, RasterError},
};

thread_local! {
    /// This thread's resizer, which keeps its working memory from one
    /// request to the next.
    static RESIZER: RefCell<fir::Resizer> = RefCell::new(fir::Resizer::new());
}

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
pub fn execute(source: &mut dyn Master, plan: &Plan) -> Result<Vec<u8>, PipelineError> {
    // 1. Decode the crop with enough detail for the output's size; the codec picks
    //    its own cheapest path (pyramid level, reduced- resolution wavelet decode,
    //    or resident raster).
    let decoded = source.decode_crop(plan.crop, (plan.out_w, plan.out_h))?;

    // 2. Resample to the output size.
    let resized = resize(decoded, plan.out_w.get(), plan.out_h.get())?;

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

    // 4. Quality, after the rotation: between quarter turns, turning a bitonal
    //    picture blends its edges into greys.
    let picture = match plan.quality {
        Quality::Default | Quality::Color => turned,
        Quality::Gray => turned.into_gray(),
        Quality::Bitonal => turned.into_bitonal(),
    };

    // 5. Encode.
    Ok(encode(&picture, plan.format)?)
}

/// Resample a raster to exactly `out_w` x `out_h`, Lanczos3 via
/// `fast_image_resize`, in the working memory this thread keeps.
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
    let options = fir::ResizeOptions::new()
        .resize_alg(fir::ResizeAlg::Convolution(fir::FilterType::Lanczos3));
    RESIZER
        .with_borrow_mut(|resizer| resizer.resize(&src, &mut dst, &options))
        .map_err(|err| PipelineError::Resize(err.to_string()))?;
    Ok(Raster::new(out_w, out_h, raster.layout(), dst.into_vec())?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bytes of working memory this thread's resizer holds after it halves
    /// a gray raster of 64 × 64.
    fn kept_after_a_resize() -> usize {
        let raster = Raster::zeroed(64, 64, Layout::Gray8).expect("a small raster");
        let halved = resize(raster, 32, 32).expect("it is halved");
        assert_eq!((halved.width(), halved.height()), (32, 32));
        RESIZER.with_borrow(fir::Resizer::size_of_internal_buffers)
    }

    #[test]
    fn a_worker_reuses_its_scratch() {
        let first = kept_after_a_resize();
        assert_ne!(first, 0);
        assert_eq!(kept_after_a_resize(), first);
    }
}
