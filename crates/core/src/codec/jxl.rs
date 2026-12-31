// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! JPEG XL masters.
//!
//! The decoder reads the region a request needs, at full size, and turns it as
//! the file says it is viewed. The format has no levels that a request could be
//! drawn from.
//!
//! Samples stored in the colours of an ICC profile are converted by it as those
//! of any other master are. Any others the decoder makes sRGB by itself.

use core::{
    error::Error,
    iter,
    num::{NonZeroU32, NonZeroU64},
};

use jxl_grid::OutOfMemory;
use jxl_oxide::{
    AllocTracker, CropInfo, EnumColourEncoding, JxlImage, Render, RenderingIntent,
    color::ColourEncoding,
    image::{ExtraChannelInfo, ImageMetadata},
};
use num_traits::cast::ToPrimitive as _;

use super::{
    Advice, Alpha, CodecError, Ladder, Master, MasterKind, Preparation, Remedy, as_served, sides,
    unread_colour,
};
use crate::{
    colour::{Conversion, Depth, Engine, Model, Samples, Statement},
    eval::CropRect,
    image::{Layout, Raster},
    info::ImageDescription,
};

/// The name a command reads a JPEG XL by.
pub(super) const INPUT: &str = "in.jxl";

/// A JPEG XL master, whose header was read and whose picture is all there.
#[derive(Debug)]
#[expect(
    clippy::module_name_repetitions,
    reason = "`jxl::Master` would SHADOW `codec::Master`, the trait it \
          implements, in any scope importing both. The prefix is what keeps \
          the implementation distinguishable from the interface."
)]
pub struct JxlMaster {
    /// The one level the format has.
    ladder: Ladder,
    /// The file. Each decode reads it anew, under a limit of its own.
    bytes: Vec<u8>,
    /// The most pixels a master decoded whole may have, which what a decode
    /// holds in memory is bounded by.
    ceiling: NonZeroU64,
    /// The layout of its colours.
    layout: Layout,
    /// The alpha after each colour.
    alpha: Option<Alpha>,
    /// How its samples become sRGB, where the decoder does not make them that.
    colour: Conversion,
    /// What makes a pyramid of it.
    remedy: Remedy,
}

impl JxlMaster {
    /// Open a JPEG XL master, a bare codestream or in boxes. A decode of it
    /// holds no more than a picture of `ceiling` pixels takes. `engine` makes
    /// what converts its samples by its profile.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when it is malformed or cut short;
    /// [`CodecError::LimitExceeded`] when its headers alone take more memory
    /// than that.
    #[inline]
    pub fn new(bytes: Vec<u8>, ceiling: NonZeroU64, engine: &Engine) -> Result<Self, CodecError> {
        let image = read(&bytes, ceiling)
            .map_err(|err| refusal(err.as_ref(), ceiling, &Remedy::made_plain_first(INPUT)))?;
        let size = sides(image.width(), image.height())?;
        if !image.is_loading_done() {
            return Err(CodecError::corrupt(
                "JPEG XL: the file ends before its picture does",
            ));
        }
        let metadata = &image.image_header().metadata;
        let (model, layout) = if metadata.grayscale() {
            (Model::Gray, Layout::Gray8)
        } else {
            (Model::Rgb, Layout::Rgb8)
        };
        let depth = if is_deep(metadata) {
            Depth::Sixteen
        } else {
            Depth::Eight
        };
        let colour = engine.conversion(profile_of(&image), model, depth);
        let alpha = metadata
            .ec_info
            .iter()
            .find_map(ExtraChannelInfo::alpha_associated)
            .map(|is_multiplied| {
                if is_multiplied {
                    Alpha::Associated
                } else {
                    Alpha::Unassociated
                }
            });
        let remedy = remedy_of(metadata, alpha, &colour);
        Ok(Self {
            ladder: Ladder::new(size),
            bytes,
            ceiling,
            layout,
            alpha,
            colour,
            remedy,
        })
    }
}

/// The image in `bytes`, whose decoder holds no more memory than the raster of
/// a picture of `ceiling` pixels, three bytes each.
///
/// # Errors
///
/// What the decoder finds wrong, or that it would hold more.
fn read(bytes: &[u8], ceiling: NonZeroU64) -> jxl_oxide::Result<JxlImage> {
    let limit = usize::try_from(ceiling.get().saturating_mul(3)).unwrap_or(usize::MAX);
    JxlImage::builder()
        .alloc_tracker(AllocTracker::with_limit(limit))
        .read(bytes)
}

/// Why the decoder stopped: at the limit that `ceiling` sets, which a copy that
/// `remedy` makes stays under, or at what is wrong with the file.
fn refusal(err: &(dyn Error + 'static), ceiling: NonZeroU64, remedy: &Remedy) -> CodecError {
    if iter::successors(Some(err), |&cause| cause.source()).any(<dyn Error>::is::<OutOfMemory>) {
        CodecError::LimitExceeded {
            what: format!(
                "decoding this JPEG XL takes more memory than the whole-decode ceiling of \
                {ceiling} pixels stands for; masters this large must be pyramidal"
            ),
            remedy: remedy.clone(),
        }
    } else {
        CodecError::corrupt(format!("JPEG XL: {err}"))
    }
}

/// The profile that a file's samples are stored in the colours of, where it has
/// one. A file in the format's own colour space, XYB, may name a profile too,
/// which its samples are not of.
fn profile_of(image: &JxlImage) -> Option<Statement> {
    if image.image_header().metadata.xyb_encoded {
        return None;
    }
    image
        .original_icc()
        .map(|icc| Statement::Profile(icc.into()))
}

/// What makes a pyramid of a master: commands for a kind whose copy a test
/// shows to hold the same pixels, lossless and of colours that libvips hands on
/// and are not converted once alpha was laid over white.
fn remedy_of(metadata: &ImageMetadata, alpha: Option<Alpha>, colour: &Conversion) -> Remedy {
    let is_kept = match &metadata.colour_encoding {
        ColourEncoding::IccProfile(_) => {
            colour.is_kept_by_vips() && (alpha.is_none() || !colour.is_needed())
        }
        ColourEncoding::Enum(stated) => stated.is_srgb(),
    };
    // libvips takes the colours of every file for ones not multiplied.
    if metadata.xyb_encoded || !is_kept || alpha == Some(Alpha::Associated) {
        return Remedy::words("make a pyramid from its source");
    }
    let source = Preparation::of(INPUT);
    let prepared = match (alpha, is_deep(metadata)) {
        (Some(_), true) => source.high_bytes().over_white(true, 8),
        (Some(_), false) => source.over_white(true, 8),
        (None, _) => source,
    };
    Remedy::commands(prepared.pyramid())
}

/// Whether a file has more than 8 bits to a sample.
fn is_deep(metadata: &ImageMetadata) -> bool {
    metadata.bit_depth.bits_per_sample() > 8
}

/// Every sample of `render`, its alpha after each colour, of 16 bits where
/// `is_deep`, a file of more than 8 to a sample, and of 8 where not.
fn samples_of(render: &Render, is_deep: bool) -> Samples {
    let mut stream = render.stream();
    let count = [stream.width(), stream.height(), stream.channels()]
        .into_iter()
        .filter_map(|each| each.to_usize())
        .fold(1, usize::saturating_mul);
    if is_deep {
        let mut samples = vec![0; count];
        stream.write_to_buffer(&mut samples);
        Samples::Sixteen(samples)
    } else {
        let mut samples = vec![0; count];
        stream.write_to_buffer(&mut samples);
        Samples::Eight(samples)
    }
}

impl Master for JxlMaster {
    #[inline]
    fn kind(&self) -> MasterKind {
        MasterKind::JpegXl
    }

    /// No-op: the decoder is built without its thread pool.
    #[inline]
    fn set_internal_parallelism(&mut self, _allow: bool) {}

    #[inline]
    fn dimensions(&self) -> (NonZeroU32, NonZeroU32) {
        self.ladder.size
    }

    #[inline]
    fn layout(&self) -> Layout {
        self.layout
    }

    #[inline]
    fn describe(&self) -> ImageDescription {
        self.ladder.describe(None)
    }

    #[inline]
    fn colour(&self) -> Option<&str> {
        self.colour.followed()
    }

    #[inline]
    fn advisories(&self) -> Vec<Advice> {
        let large = self.ladder.is_large_with_one_level().then(|| Advice {
            what: "large JPEG XL: the format has no reduced levels, so zoomed-out requests decode \
                the full image"
                .to_owned(),
            remedy: self.remedy.clone(),
        });
        unread_colour(&self.colour)
            .into_iter()
            .chain(large)
            .collect()
    }

    #[inline]
    fn decode_crop(
        &mut self,
        crop: CropRect,
        _output: (NonZeroU32, NonZeroU32),
    ) -> Result<Raster, CodecError> {
        let (width, height) = (crop.width.get(), crop.height.get());
        let refused =
            |err: Box<dyn Error + Send + Sync>| refusal(err.as_ref(), self.ceiling, &self.remedy);
        let mut image = read(&self.bytes, self.ceiling).map_err(refused)?;
        if profile_of(&image).is_none() {
            image.request_color_encoding(match self.layout {
                Layout::Gray8 => EnumColourEncoding::gray_srgb(RenderingIntent::Relative),
                Layout::Rgb8 => EnumColourEncoding::srgb(RenderingIntent::Relative),
            });
        }
        image.set_image_region(CropInfo {
            width,
            height,
            left: crop.x,
            top: crop.y,
        });
        // An animation's first frame.
        let render = image.render_frame(0).map_err(refused)?;
        let samples = samples_of(&render, is_deep(&image.image_header().metadata));
        as_served(
            samples,
            self.alpha,
            &self.colour,
            self.layout,
            (width, height),
        )
    }
}

#[cfg(test)]
mod tests;
