// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! JPEG XL masters.
//!
//! The decoder reads the region a request needs, at full size, converts its
//! colours to sRGB and turns it as the file says it is viewed. The format
//! has no levels that a request could be drawn from.

use core::{error::Error, iter, num::NonZeroU32};

use jxl_grid::OutOfMemory;
use jxl_oxide::{AllocTracker, CropInfo, EnumColourEncoding, JxlImage, Render, RenderingIntent};

use super::{Advice, CodecError, Ladder, Master, MasterKind, Preparation, Remedy, sides};
use crate::{
    colour::{Conversion, Depth, Engine, Model, Statement},
    eval::CropRect,
    image::{AlphaRaster, Layout, Raster},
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
    ceiling: u64,
    /// The layout of its colours.
    layout: Layout,
    /// What it says its colours are. The decoder makes the conversion.
    colour: Conversion,
    /// What makes a pyramid of it.
    remedy: Remedy,
}

impl JxlMaster {
    /// Open a JPEG XL master, a bare codestream or in boxes. A decode of it
    /// holds no more than a picture of `ceiling` pixels takes. `engine` reads
    /// what the file says its colours are.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when it is malformed or cut short;
    /// [`CodecError::LimitExceeded`] when its headers alone take more memory
    /// than that.
    #[inline]
    pub fn new(bytes: Vec<u8>, engine: &Engine, ceiling: u64) -> Result<Self, CodecError> {
        let image = read(&bytes, ceiling)
            .map_err(|err| refusal(err.as_ref(), ceiling, &Remedy::made_plain_first(INPUT)))?;
        let size = sides(image.width(), image.height())?;
        if !image.is_loading_done() {
            return Err(CodecError::corrupt(
                "JPEG XL: the file ends before its picture does",
            ));
        }
        let (model, layout) = if image.image_header().metadata.grayscale() {
            (Model::Gray, Layout::Gray8)
        } else {
            (Model::Rgb, Layout::Rgb8)
        };
        // The file's own profile, or one that the decoder writes of what the
        // file says in another way.
        let stated = Statement::Profile(image.rendered_icc().into());
        let colour = engine.conversion([stated], model, Depth::Eight);
        let remedy = remedy_of(&image, is_srgb(&colour));
        Ok(Self {
            ladder: Ladder::new(size),
            bytes,
            ceiling,
            layout,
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
fn read(bytes: &[u8], ceiling: u64) -> jxl_oxide::Result<JxlImage> {
    let limit = usize::try_from(ceiling.saturating_mul(3)).unwrap_or(usize::MAX);
    JxlImage::builder()
        .alloc_tracker(AllocTracker::with_limit(limit))
        .read(bytes)
}

/// Why the decoder stopped: at the limit that `ceiling` sets, which a copy that
/// `remedy` makes stays under, or at what is wrong with the file.
fn refusal(err: &(dyn Error + 'static), ceiling: u64, remedy: &Remedy) -> CodecError {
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

/// Whether samples of this `colour` are sRGB as they are stored. Of one that
/// the engine does not read, the decoder is asked.
fn is_srgb(colour: &Conversion) -> bool {
    colour.followed().is_some() && !colour.is_needed()
}

/// What makes a pyramid of a master: commands for a lossless one in sRGB, whose
/// copy a test shows to hold the same pixels.
fn remedy_of(image: &JxlImage, is_srgb: bool) -> Remedy {
    let metadata = &image.image_header().metadata;
    if metadata.xyb_encoded || !is_srgb {
        return Remedy::words("make a pyramid from its source");
    }
    let is_deep = metadata.bit_depth.bits_per_sample() > 8;
    let source = Preparation::of(INPUT);
    let prepared = match (metadata.alpha(), is_deep) {
        (Some(_), true) => source.high_bytes().over_white(true, 8),
        (Some(_), false) => source.over_white(true, 8),
        (None, _) => source,
    };
    Remedy::commands(prepared.pyramid())
}

/// Every colour and alpha sample of `render`, `count` of them, at 8 bits: the
/// high byte of each where `is_deep`, a file of more than 8.
fn samples_of(render: &Render, count: usize, is_deep: bool) -> Vec<u8> {
    let mut stream = render.stream();
    if is_deep {
        let mut samples = vec![0_u16; count];
        stream.write_to_buffer(&mut samples);
        samples
            .into_iter()
            .map(|sample| {
                let [high, _] = sample.to_be_bytes();
                high
            })
            .collect()
    } else {
        let mut samples = vec![0_u8; count];
        stream.write_to_buffer(&mut samples);
        samples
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
        if !self.ladder.is_large_with_one_level() {
            return Vec::new();
        }
        vec![Advice {
            what: "large JPEG XL: the format has no reduced levels, so zoomed-out requests decode \
                the full image"
                .to_owned(),
            remedy: self.remedy.clone(),
        }]
    }

    #[inline]
    fn decode_crop(
        &mut self,
        crop: CropRect,
        _output: (NonZeroU32, NonZeroU32),
    ) -> Result<Raster, CodecError> {
        let layout = self.layout;
        let (width, height) = (crop.width.get(), crop.height.get());
        let refused =
            |err: Box<dyn Error + Send + Sync>| refusal(err.as_ref(), self.ceiling, &self.remedy);
        let mut image = read(&self.bytes, self.ceiling).map_err(refused)?;
        if !is_srgb(&self.colour) {
            image.request_color_encoding(match layout {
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
        let metadata = &image.image_header().metadata;
        let is_deep = metadata.bit_depth.bits_per_sample() > 8;
        let colours = layout.buffer_len(width, height)?;
        Ok(if metadata.alpha().is_some() {
            let alphas = Layout::Gray8.buffer_len(width, height)?;
            let samples = samples_of(&render, colours.saturating_add(alphas), is_deep);
            AlphaRaster::new(width, height, layout, samples)?.flatten_over_white()
        } else {
            Raster::new(width, height, layout, samples_of(&render, colours, is_deep))?
        })
    }
}
