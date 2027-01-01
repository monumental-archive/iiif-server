// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! JPEG XL masters.
//!
//! The decoder reads the region a request needs, at full size, and turns it as
//! the file says it is viewed. The format has no levels that a request could be
//! drawn from.
//!
//! Samples stored in the colours of an ICC profile are converted by it as those
//! of any other master are, inks among them. Any others the decoder makes sRGB
//! by itself.

use core::{
    error::Error,
    iter,
    num::{NonZeroU32, NonZeroU64},
    ops::Not,
};

use jxl_grid::OutOfMemory;
use jxl_oxide::{
    AllocTracker, CropInfo, EnumColourEncoding, JxlImage, Render, RenderingIntent,
    color::{ColourEncoding, TransferFunction},
    frame::Encoding,
    image::{ExtraChannelInfo, ImageMetadata},
};
use num_traits::cast::ToPrimitive as _;

use super::{
    Advice, Alpha, CodecError, DEFAULT_MAX_DECODE_PIXELS, Ladder, Master, MasterKind, Preparation,
    Remedy, as_served, samples_to_a_pixel, sides, unread_colour,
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
        let profile = profile_of(&image);
        // A file in inks has a profile of them: the format has no other word
        // for them.
        let (model, layout) = if profile.is_some() && image.pixel_format().has_black() {
            (Model::Cmyk, Layout::Rgb8)
        } else if metadata.grayscale() {
            (Model::Gray, Layout::Gray8)
        } else {
            (Model::Rgb, Layout::Rgb8)
        };
        let depth = if is_deep(metadata) {
            Depth::Sixteen
        } else if is_by_transform(&image) {
            Depth::SixteenOfEight
        } else {
            Depth::Eight
        };
        let colour = engine.conversion(profile, model, depth);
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

/// A picture as the decoder makes it, before anything of it is cut to 8 bits,
/// laid over white or converted to be served.
#[derive(Debug)]
#[non_exhaustive]
pub struct Stored {
    /// How many rows it has, how many columns, and how many channels.
    pub shape: [usize; 3],
    /// Its samples, by rows, each channel of a pixel after another: its colours,
    /// and then the extra ones as the file lists them. What a file holds as a
    /// whole number is a part of the largest it can hold.
    pub samples: Vec<f32>,
    /// The profile that the file holds.
    pub profile: Option<Vec<u8>>,
}

/// The first frame of the JPEG XL in `file`, turned as it is viewed, in the
/// colours of the ICC profile `colours`, or without one in the file's own.
///
/// A file in the format's own colour space, XYB, may name a profile that the
/// decoder has no other words for. Its samples are not of it, so its own colours
/// are then the light that they decode to, before any curve.
///
/// This is what the decoder is held to the standard's reference pictures by. A
/// spot colour is a channel in them and not ink on the others, so it is here.
///
/// # Errors
///
/// As [`JxlMaster::new`], or the decoder cannot make those colours.
#[inline]
pub fn stored_samples(file: &[u8], colours: Option<&[u8]>) -> Result<Stored, CodecError> {
    let remedy = Remedy::made_plain_first(INPUT);
    let refused = |err: Box<dyn Error + Send + Sync>| {
        refusal(err.as_ref(), DEFAULT_MAX_DECODE_PIXELS, &remedy)
    };
    let mut image = read(file, DEFAULT_MAX_DECODE_PIXELS).map_err(refused)?;
    image.set_render_spot_color(false);
    let metadata = &image.image_header().metadata;
    if let Some(profile) = colours {
        image.request_icc(profile).map_err(refused)?;
    } else if metadata.xyb_encoded && image.original_icc().is_some() {
        let mut light = if metadata.grayscale() {
            EnumColourEncoding::gray_srgb(RenderingIntent::Relative)
        } else {
            EnumColourEncoding::srgb(RenderingIntent::Relative)
        };
        light.tf = TransferFunction::Linear;
        image.request_color_encoding(light);
    }
    let picture = image.render_frame(0).map_err(refused)?.image_all_channels();
    Ok(Stored {
        shape: [picture.height(), picture.width(), picture.channels()],
        samples: picture.buf().to_vec(),
        profile: image.original_icc().map(<[u8]>::to_vec),
    })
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
    if metadata.xyb_encoded
        || !is_kept
        || alpha == Some(Alpha::Associated)
        || colour.model() == Model::Cmyk
    {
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

/// Whether any frame that makes the first picture is coded by transform, so that
/// the decoder has more of a sample than the file states.
fn is_by_transform(image: &JxlImage) -> bool {
    (0..)
        .map_while(|at| image.frame(at))
        .map(|frame| frame.header())
        .find(|header| header.encoding == Encoding::VarDct || header.is_keyframe())
        .is_some_and(|header| header.encoding == Encoding::VarDct)
}

/// Turn the light that each ink leaves, which the format stores of a file in
/// inks (ISO/IEC 18181-1), into the ink, in pixels of so many samples. An alpha
/// after the four is no ink.
fn to_inks<S>(samples: &mut [S], to_a_pixel: usize)
where
    S: Copy + Not<Output = S>,
{
    for pixel in samples.chunks_mut(to_a_pixel) {
        for sample in pixel.iter_mut().take(4) {
            *sample = !*sample;
        }
    }
}

/// Every sample of `render`, its alpha after each colour, at `depth`.
fn samples_of(render: &Render, depth: Depth) -> Samples {
    let mut stream = render.stream();
    let count = [stream.width(), stream.height(), stream.channels()]
        .into_iter()
        .filter_map(|each| each.to_usize())
        .fold(1, usize::saturating_mul);
    match depth {
        Depth::Eight => {
            let mut samples = vec![0; count];
            stream.write_to_buffer(&mut samples);
            Samples::Eight(samples)
        }
        Depth::Sixteen | Depth::SixteenOfEight => {
            let mut samples = vec![0; count];
            stream.write_to_buffer(&mut samples);
            Samples::Sixteen(samples)
        }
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
        let mut samples = samples_of(&render, self.colour.depth());
        let model = self.colour.model();
        if model == Model::Cmyk {
            let to_a_pixel = samples_to_a_pixel(model, self.alpha);
            match &mut samples {
                Samples::Eight(stored) => to_inks(stored, to_a_pixel),
                Samples::Sixteen(stored) => to_inks(stored, to_a_pixel),
            }
        }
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
