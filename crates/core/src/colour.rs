// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What a master says its colours are, and the conversion of its samples to
//! sRGB by that.
//!
//! A decoder says what its file states, and hands over the samples at the
//! depth it decodes them at. What comes back is sRGB, or gray on sRGB's curve,
//! at 8 bits: nothing after a decoder knows that a profile exists.

extern crate alloc;

use alloc::sync::Arc;
use core::{convert::identity, fmt, num::NonZero};
use std::{
    collections::HashSet,
    sync::{Mutex, MutexGuard, PoisonError},
};

use exif::{Exif, In, Reader, Tag, Value};
use lru::LruCache;
use moxcms::{
    Chromaticity, CicpColorPrimaries, CicpProfile, CmsError, ColorPrimaries, ColorProfile,
    DataColorSpace, InterpolationMethod, MatrixCoefficients, ParsingOptions, ProfileText,
    RenderingIntent, ToneReprCurve, TransferCharacteristics, Transform8BitExecutor,
    Transform16BitExecutor, TransformExecutor, TransformOptions, curve_from_gamma,
};
use num_traits::cast::ToPrimitive as _;

use crate::codec::CodecError;

/// How many conversions an [`Engine`] keeps.
const KEPT: NonZero<usize> = NonZero::<usize>::MIN.saturating_add(7);

/// The parts of one that a PNG counts a gamma and a chromaticity in (PNG,
/// third edition, 11.3.2.1 and 11.3.2.2).
const PNG_PARTS: f32 = 100_000.0;

/// The longest ICC profile the engine reads, in bytes.
pub(crate) fn profile_limit() -> usize {
    ParsingOptions::default().max_profile_size
}

/// What the samples of one pixel are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Model {
    /// Gray.
    Gray,
    /// Gray, and its alpha.
    GrayAlpha,
    /// Red, green and blue.
    Rgb,
    /// Red, green and blue, and their alpha.
    RgbAlpha,
    /// Cyan, magenta, yellow and black, each as much ink as its number.
    Cmyk,
}

impl Model {
    /// This one, by the engine's name.
    const fn layout(self) -> moxcms::Layout {
        match self {
            Self::Gray => moxcms::Layout::Gray,
            Self::GrayAlpha => moxcms::Layout::GrayAlpha,
            Self::Rgb => moxcms::Layout::Rgb,
            // Four inks are laid out as four samples of any other kind are.
            Self::RgbAlpha | Self::Cmyk => moxcms::Layout::Rgba,
        }
    }

    /// How many samples a pixel has.
    pub(crate) const fn samples(self) -> u8 {
        match self {
            Self::Gray => 1,
            Self::GrayAlpha => 2,
            Self::Rgb => 3,
            Self::RgbAlpha | Self::Cmyk => 4,
        }
    }

    /// What it is once converted.
    const fn converted(self) -> Self {
        match self {
            Self::Cmyk => Self::Rgb,
            Self::Gray | Self::GrayAlpha | Self::Rgb | Self::RgbAlpha => self,
        }
    }

    /// The colour space that a profile of such samples is of.
    const fn space(self) -> DataColorSpace {
        match self {
            Self::Gray | Self::GrayAlpha => DataColorSpace::Gray,
            Self::Rgb | Self::RgbAlpha => DataColorSpace::Rgb,
            Self::Cmyk => DataColorSpace::Cmyk,
        }
    }
}

/// How many bits a decoder gives each sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Depth {
    /// 8.
    Eight,
    /// 16.
    Sixteen,
    /// 16, for a sample that its file states as 8 or fewer: the decoder has more
    /// of it than the file says.
    SixteenOfEight,
}

impl Depth {
    /// The one that holds samples of so many `bits`.
    pub(crate) const fn holding(bits: u16) -> Self {
        if bits > 8 { Self::Sixteen } else { Self::Eight }
    }

    /// What brings a sample of 16 bits to 8. One that its file states as more
    /// than 8 is its high byte, as the `png` crate has it, so that an image is
    /// served the same from any format; any other is the nearest.
    fn cut(self) -> fn(u16) -> u8 {
        match self {
            Self::SixteenOfEight => nearest,
            Self::Eight | Self::Sixteen => high_byte,
        }
    }
}

/// Samples as a decoder gives them, each pixel's together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Samples {
    /// Of 8 bits.
    Eight(Vec<u8>),
    /// Of 16 bits.
    Sixteen(Vec<u16>),
}

/// The high byte of a sample of 16 bits.
const fn high_byte(sample: u16) -> u8 {
    let [high, _] = sample.to_be_bytes();
    high
}

/// The nearest of 8 bits to a sample of 16.
fn nearest(sample: u16) -> u8 {
    let most = u32::from(u16::MAX);
    // `most` is odd, so no sample lies halfway.
    u32::from(sample)
        .saturating_mul(u8::MAX.into())
        .saturating_add(most >> 1_u32)
        .checked_div(most)
        .and_then(|level| level.to_u8())
        .unwrap_or(u8::MAX)
}

/// One way in which a file says what its colours are.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Statement {
    /// The bytes of an ICC profile.
    Profile(Arc<[u8]>),
    /// Adobe RGB, which a camera's file names in its EXIF block and has no
    /// profile for.
    AdobeRgbByExif,
    /// sRGB, by name.
    Srgb,
    /// The code points of ITU-T H.273.
    CodePoints {
        /// Those of the primaries.
        primaries: u8,
        /// Those of the transfer characteristics.
        transfer: u8,
        /// Whether the samples use their whole range.
        is_full_range: bool,
    },
    /// The numbers of a PNG, 100,000 of which are one.
    Gamma {
        /// The power that light was raised to.
        gamma: u32,
        /// The x and y of white, red, green and blue; sRGB's where the file
        /// has none.
        chromaticities: Option<[(u32, u32); 4]>,
    },
}

impl Statement {
    /// The profile that this says samples of a `model` have, and what to call
    /// it.
    ///
    /// # Errors
    ///
    /// Why it cannot be read, in the engine's words where it is the engine
    /// that says so.
    pub(crate) fn profile(&self, model: Model) -> Result<(ColorProfile, String), String> {
        let (colours, name) = match self {
            Self::Profile(bytes) => return read_profile(bytes, model),
            Self::AdobeRgbByExif => (
                ColorProfile::new_adobe_rgb(),
                "Adobe RGB, by EXIF".to_owned(),
            ),
            Self::Srgb => (ColorProfile::new_srgb(), "sRGB".to_owned()),
            &Self::CodePoints {
                primaries,
                transfer,
                is_full_range,
            } => (
                by_code_points(primaries, transfer, is_full_range)?,
                format!("code points {primaries} and {transfer} (cICP)"),
            ),
            &Self::Gamma {
                gamma,
                chromaticities,
            } => {
                let power = PNG_PARTS / gamma.to_f32().unwrap_or(f32::INFINITY);
                let name = format!("a gamma of {power:.2}");
                (by_gamma(power, chromaticities)?, name)
            }
        };
        let profile = match model {
            Model::Gray | Model::GrayAlpha => of_gray(colours.red_trc),
            Model::Rgb | Model::RgbAlpha => colours,
            Model::Cmyk => return Err("it describes light, and the samples are inks".to_owned()),
        };
        Ok((profile, name))
    }
}

/// The profile in `bytes`, for samples of a `model`, and its own description.
///
/// # Errors
///
/// It does not parse, or is of samples of another kind.
fn read_profile(bytes: &[u8], model: Model) -> Result<(ColorProfile, String), String> {
    let mut profile = ColorProfile::new_from_slice(&with_one_text_a_tag(bytes)?)
        .map_err(|err| err.to_string())?;
    if profile.color_space != model.space() {
        return Err(format!(
            "it is a profile of {:?} samples, and these are {:?}",
            profile.color_space,
            model.space()
        ));
    }
    // A profile without the table of an intent has the perceptual one for it
    // (ICC.1:2022, 8.2), and the engine does not look there.
    if profile.lut_a_to_b_colorimetric.is_none() {
        profile.lut_a_to_b_colorimetric = profile.lut_a_to_b_perceptual.take();
    }
    let name = description(&profile);
    Ok((profile, name))
}

/// The profile in `bytes`, each text in it cut to its first translation.
///
/// The translations of one text may share their letters, and tags may share a
/// text, so that a small file spells out more than a machine holds. The engine
/// copies each: with this, one copy of the file for a tag it knows is the most
/// it can make.
///
/// # Errors
///
/// A tag is there twice, which the standard rules out (ICC.1:2022, 7.3.1).
fn with_one_text_a_tag(bytes: &[u8]) -> Result<Vec<u8>, String> {
    /// The header, and the number of tags after it.
    const TABLE: usize = 132;
    let mut bounded = bytes.to_vec();
    let mut seen = HashSet::new();
    let (tags, _) = bytes.get(TABLE..).unwrap_or(&[]).as_chunks::<12>();
    let count = bytes
        .get(128..TABLE)
        .and_then(|number| number.first_chunk())
        .and_then(|number| u32::from_be_bytes(*number).to_usize())
        .unwrap_or(0);
    for &[a, b, c, d, place @ .., _, _, _, _] in tags.iter().take(count) {
        if !seen.insert([a, b, c, d]) {
            return Err("it has a tag twice".to_owned());
        }
        let translations = u32::from_be_bytes(place)
            .to_usize()
            .and_then(|start| bounded.get_mut(start..)?.first_chunk_mut::<12>())
            .filter(|text| text.starts_with(b"mluc"));
        if let Some([.., high, upper, lower, low]) = translations {
            [*high, *upper, *lower, *low] = [0, 0, 0, 1];
        }
    }
    Ok(bounded)
}

/// What a `profile` calls itself, fit for a line of a terminal.
pub(crate) fn description(profile: &ColorProfile) -> String {
    let words = match &profile.description {
        Some(ProfileText::PlainString(text)) => text.as_str(),
        Some(ProfileText::Localizable(texts)) => {
            texts.first().map_or("", |first| first.value.as_str())
        }
        Some(ProfileText::Description(text)) => text.ascii_string.as_str(),
        None => "",
    };
    let shown: String = words.chars().filter(|each| !each.is_control()).collect();
    if shown.trim().is_empty() {
        "a profile with no name".to_owned()
    } else {
        shown
    }
}

/// The profile of the code points of the `primaries` and the `transfer`.
///
/// # Errors
///
/// They are not the code points of any colours, or the samples do not use
/// their whole range, which the engine does not undo.
fn by_code_points(
    primaries: u8,
    transfer: u8,
    is_full_range: bool,
) -> Result<ColorProfile, String> {
    if !is_full_range {
        return Err("its samples are of the narrow range".to_owned());
    }
    let read = || {
        let color_primaries = CicpColorPrimaries::try_from(primaries)?;
        let transfer_characteristics = TransferCharacteristics::try_from(transfer)?;
        // moxcms 0.8.1 says `false` of every code point it is given to follow,
        // so each is asked for here, where the engine says what it lacks.
        ColorPrimaries::try_from(color_primaries).map(drop)?;
        ToneReprCurve::try_from(transfer_characteristics).map(drop)?;
        Ok(ColorProfile::new_from_cicp(CicpProfile {
            color_primaries,
            transfer_characteristics,
            matrix_coefficients: MatrixCoefficients::Identity,
            full_range: is_full_range,
        }))
    };
    read().map_err(|err: CmsError| err.to_string())
}

/// The profile of light raised to the inverse of `power`, of the
/// `chromaticities` of a PNG or of sRGB's.
///
/// # Errors
///
/// The chromaticities are of no colours: white has no light, or the primaries
/// are on one line.
fn by_gamma(power: f32, chromaticities: Option<[(u32, u32); 4]>) -> Result<ColorProfile, String> {
    let mut profile = ColorProfile::new_srgb();
    // The engine would follow the code points of sRGB before the curves.
    profile.cicp = None;
    if let Some(stated) = chromaticities {
        if !are_of_colours(stated) {
            return Err("its chromaticities are of no colours".to_owned());
        }
        let part = |number: u32| number.to_f32().unwrap_or(f32::INFINITY) / PNG_PARTS;
        let [white, red, green, blue] = stated.map(|(x, y)| Chromaticity::new(part(x), part(y)));
        profile.update_rgb_colorimetry(white.to_xyyb(), ColorPrimaries { red, green, blue });
    }
    let curve = curve_from_gamma(power);
    profile.red_trc = Some(curve.clone());
    profile.green_trc = Some(curve.clone());
    profile.blue_trc = Some(curve);
    Ok(profile)
}

/// Whether white, red, green and blue of these x and y make colours: white has
/// light, and the three others are the corners of a triangle.
fn are_of_colours([(_, white), red, green, blue]: [(u32, u32); 4]) -> bool {
    let from_red = |(x, y): (u32, u32)| {
        let side = |to: u32, from: u32| i128::from(to).saturating_sub(from.into());
        (side(x, red.0), side(y, red.1))
    };
    let (to_green, to_blue) = (from_red(green), from_red(blue));
    white != 0 && to_green.0.saturating_mul(to_blue.1) != to_green.1.saturating_mul(to_blue.0)
}

/// The profile of gray on a `curve`.
fn of_gray(curve: Option<ToneReprCurve>) -> ColorProfile {
    let mut profile = ColorProfile::new_gray_with_gamma(1.0);
    profile.gray_trc = curve;
    profile
}

/// What samples of a `model` are converted to: sRGB, or gray on its curve.
fn destination(model: Model) -> ColorProfile {
    let srgb = ColorProfile::new_srgb();
    match model {
        Model::Gray | Model::GrayAlpha => of_gray(srgb.red_trc),
        Model::Rgb | Model::RgbAlpha | Model::Cmyk => srgb,
    }
}

/// How the engine makes every conversion.
fn options() -> TransformOptions {
    TransformOptions {
        rendering_intent: RenderingIntent::RelativeColorimetric,
        prefer_fixed_point: false,
        interpolation_method: InterpolationMethod::Tetrahedral,
        ..TransformOptions::default()
    }
}

/// A conversion the engine has made ready, for samples of one depth.
#[derive(Clone)]
enum Transform {
    /// Of 8 bits.
    Eight(Arc<Transform8BitExecutor>),
    /// Of 16 bits.
    Sixteen(Arc<Transform16BitExecutor>),
}

impl fmt::Debug for Transform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Eight(_) => "Eight",
            Self::Sixteen(_) => "Sixteen",
        })
    }
}

/// The conversion from `profile` of samples of 8 bits and a `model`.
///
/// # Errors
///
/// The engine makes none.
fn of_8_bits(profile: &ColorProfile, model: Model) -> Result<Arc<Transform8BitExecutor>, CmsError> {
    let (from, to) = (model.layout(), model.converted().layout());
    profile.create_transform_8bit(from, &destination(model), to, options())
}

/// `samples` of a `model` by the conversion `transform`, each cut to 8 bits by
/// `cut`. They are converted a part at a time: a picture decoded whole may take
/// a gigabyte, and is not held twice at 16 bits.
///
/// # Errors
///
/// They are not whole pixels.
fn applied<S>(
    transform: &dyn TransformExecutor<S>,
    model: Model,
    samples: &[S],
    cut: fn(S) -> u8,
) -> Result<Vec<u8>, CmsError>
where
    S: Copy + Default,
{
    /// The pixels of a part.
    const PART: usize = 4096;
    let stored_length = usize::from(model.samples());
    let length = usize::from(model.converted().samples());
    let mut part = vec![S::default(); PART.saturating_mul(length)];
    let mut converted =
        Vec::with_capacity(samples.chunks(stored_length).len().saturating_mul(length));
    for stored in samples.chunks(PART.saturating_mul(stored_length)) {
        let pixels = stored.chunks(stored_length).len();
        let (made, _) = part.split_at_mut(pixels.saturating_mul(length));
        transform.transform(stored, made)?;
        converted.extend(made.iter().copied().map(cut));
    }
    Ok(converted)
}

/// The furthest that converting from `profile` moves a sample of gray, or of
/// red, green or blue alone, at any of their 256 values.
///
/// # Errors
///
/// The engine makes no conversion from it.
fn furthest_from_srgb(profile: &ColorProfile, model: Model) -> Result<u8, CmsError> {
    let ramps: Vec<u8> = match model {
        Model::Gray => (0..=u8::MAX).collect(),
        Model::GrayAlpha | Model::Rgb | Model::RgbAlpha | Model::Cmyk => (0..=u8::MAX)
            .flat_map(|value| {
                let (all, red) = ([value; 3], [value, 0, 0]);
                [all, red, [0, value, 0], [0, 0, value]]
            })
            .flatten()
            .collect(),
    };
    let converted = applied(of_8_bits(profile, model)?.as_ref(), model, &ramps, identity)?;
    let moved = ramps.iter().zip(&converted);
    Ok(moved
        .map(|(before, after)| before.abs_diff(*after))
        .max()
        .unwrap_or(0))
}

/// What samples whose colours are stated so are converted by, or nothing where
/// they are sRGB as they are; and what to call the statement.
type Reading = (Option<Transform>, String);

/// Read a `statement` of samples of a `model` and a `depth`.
///
/// # Errors
///
/// It cannot be read, for these reasons.
fn read(statement: &Statement, model: Model, depth: Depth) -> Result<Reading, String> {
    let (profile, name) = statement.profile(model)?;
    let transform = || {
        let opaque = match model {
            Model::Cmyk => None,
            Model::Gray | Model::GrayAlpha => Some(Model::Gray),
            Model::Rgb | Model::RgbAlpha => Some(Model::Rgb),
        };
        // The nearest that converting there and back again comes is 1. What
        // is no further than that is sRGB, and is served as it is stored.
        if let Some(light) = opaque
            && furthest_from_srgb(&profile, light)? <= 1
        {
            return Ok(None);
        }
        Ok(Some(match depth {
            Depth::Eight => Transform::Eight(of_8_bits(&profile, model)?),
            Depth::Sixteen | Depth::SixteenOfEight => {
                Transform::Sixteen(profile.create_transform_16bit(
                    model.layout(),
                    &destination(model),
                    model.converted().layout(),
                    options(),
                )?)
            }
        }))
    };
    let made = transform().map_err(|err: CmsError| err.to_string())?;
    Ok((made, name))
}

/// What makes conversions to sRGB, and keeps the last few it made: one from
/// inks takes longer to make than a tile takes to convert.
///
/// A server has one, which every master is opened with.
pub struct Engine {
    /// The conversions, by what each was made from.
    made: Mutex<LruCache<(Statement, Model, Depth), Reading>>,
}

impl fmt::Debug for Engine {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine").finish_non_exhaustive()
    }
}

impl Default for Engine {
    #[inline]
    fn default() -> Self {
        Self {
            made: Mutex::new(LruCache::new(KEPT)),
        }
    }
}

impl Engine {
    /// The conversions kept. A panic elsewhere leaves them whole.
    fn made(&self) -> MutexGuard<'_, LruCache<(Statement, Model, Depth), Reading>> {
        self.made.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The conversion to sRGB of samples of a `model` and a `depth`, by the
    /// first of the `statements` of their file that can be read.
    ///
    /// One that cannot is no statement, and a file with none is taken for
    /// sRGB.
    pub(crate) fn conversion(
        &self,
        statements: impl IntoIterator<Item = Statement>,
        model: Model,
        depth: Depth,
    ) -> Conversion {
        let mut said = Said::Nothing;
        for statement in statements {
            let is_profile = matches!(statement, Statement::Profile(_));
            match self.reading(statement, model, depth) {
                Ok((transform, name)) => {
                    return Conversion {
                        model,
                        depth,
                        transform,
                        said: Said::Followed { name, is_profile },
                    };
                }
                Err(why) if said == Said::Nothing => said = Said::Unread(why),
                Err(_) => {}
            }
        }
        Conversion {
            model,
            depth,
            transform: None,
            said,
        }
    }

    /// What `statement` comes to, from those kept or read now. The lock is not
    /// held while it is read.
    ///
    /// # Errors
    ///
    /// As [`read`].
    fn reading(&self, statement: Statement, model: Model, depth: Depth) -> Result<Reading, String> {
        let key = (statement, model, depth);
        if let Some(kept) = self.made().get(&key) {
            return Ok(kept.clone());
        }
        let reading = read(&key.0, model, depth)?;
        self.made().put(key, reading.clone());
        Ok(reading)
    }
}

/// What a file says of its colours, as far as it could be read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Said {
    /// Nothing.
    Nothing,
    /// What is followed.
    Followed {
        /// What to call it.
        name: String,
        /// Whether it is an ICC profile.
        is_profile: bool,
    },
    /// Something that cannot be read, for this reason.
    Unread(String),
}

/// How the samples of a master become sRGB.
#[derive(Debug, Clone)]
pub(crate) struct Conversion {
    /// What the samples are.
    model: Model,
    /// How many bits they have.
    depth: Depth,
    /// What converts them, where they are not served as they are stored.
    transform: Option<Transform>,
    /// What the file says of them.
    said: Said,
}

impl Conversion {
    /// What the file says its colours are, where that is followed.
    pub(crate) fn followed(&self) -> Option<&str> {
        match &self.said {
            Said::Followed {
                name,
                is_profile: _,
            } => Some(name),
            Said::Nothing | Said::Unread(_) => None,
        }
    }

    /// Why what the file says of its colours cannot be read, where that is so.
    pub(crate) fn unread(&self) -> Option<&str> {
        match &self.said {
            Said::Unread(why) => Some(why),
            Said::Nothing
            | Said::Followed {
                name: _,
                is_profile: _,
            } => None,
        }
    }

    /// What the samples are.
    pub(crate) const fn model(&self) -> Model {
        self.model
    }

    /// How many bits its samples are to be taken at. What is not converted is
    /// rounded once, by the decoder, so a sample stated as 8 is taken at 8.
    pub(crate) const fn depth(&self) -> Depth {
        let is_converted = self.is_needed() || matches!(self.model, Model::Cmyk);
        match self.depth {
            Depth::SixteenOfEight if is_converted => Depth::SixteenOfEight,
            Depth::SixteenOfEight | Depth::Eight => Depth::Eight,
            Depth::Sixteen => Depth::Sixteen,
        }
    }

    /// Whether a TIFF that libvips makes of the master, its samples as they
    /// are, is served in the same colours. libvips hands a profile on to one,
    /// and nothing else that says what the colours are.
    pub(crate) const fn is_kept_by_vips(&self) -> bool {
        match self.said {
            Said::Nothing => true,
            Said::Followed {
                is_profile,
                name: _,
            } => is_profile || self.transform.is_none(),
            Said::Unread(_) => false,
        }
    }

    /// Whether the samples are converted, and not served as they are stored.
    pub(crate) const fn is_needed(&self) -> bool {
        self.transform.is_some()
    }

    /// `samples` that are not converted, at 8 bits.
    pub(crate) fn at_8_bits(&self, samples: Samples) -> Vec<u8> {
        match samples {
            Samples::Eight(stored) => stored,
            Samples::Sixteen(stored) => stored.into_iter().map(self.depth.cut()).collect(),
        }
    }

    /// `samples` as sRGB at 8 bits, converted at the depth they come in and cut
    /// after.
    ///
    /// # Errors
    ///
    /// [`CodecError::Corrupt`] when they are not of the depth the master was
    /// opened with, or not whole pixels.
    pub(crate) fn to_srgb(&self, samples: Samples) -> Result<Vec<u8>, CodecError> {
        let model = self.model;
        let made = match (&self.transform, samples) {
            (None, Samples::Eight(inks)) if model == Model::Cmyk => {
                Ok(left_of_white(&inks, u8::MAX, identity))
            }
            (None, Samples::Sixteen(inks)) if model == Model::Cmyk => {
                Ok(left_of_white(&inks, u16::MAX, self.depth.cut()))
            }
            (None, stored) => Ok(self.at_8_bits(stored)),
            (Some(Transform::Eight(transform)), Samples::Eight(stored)) => {
                applied(transform.as_ref(), model, &stored, identity)
            }
            (Some(Transform::Sixteen(transform)), Samples::Sixteen(stored)) => {
                applied(transform.as_ref(), model, &stored, self.depth.cut())
            }
            (Some(_), _) => return Err(CodecError::corrupt(OTHER_DEPTH)),
        };
        made.map_err(|err| CodecError::corrupt(format!("colour conversion: {err}")))
    }
}

/// What is wrong with samples whose depth is not the one their image states.
pub(crate) const OTHER_DEPTH: &str = "samples are not of the depth their image was opened with";

/// The light that inks on white paper leave, where no profile describes them:
/// of each of cyan, magenta and yellow what it leaves of `white`, times what
/// black leaves, each `cut` to 8 bits. It is what the JPEG decoder makes of the
/// same inks.
fn left_of_white<S>(inks: &[S], white: S, cut: fn(S) -> u8) -> Vec<u8>
where
    S: Copy + Into<u64> + TryFrom<u64>,
{
    let most: u64 = white.into();
    let (pixels, _) = inks.as_chunks::<4>();
    pixels
        .iter()
        .flat_map(|&[cyan, magenta, yellow, black]| {
            [cyan, magenta, yellow].map(|ink| {
                let [light, unblackened] =
                    [ink, black].map(|each| most.saturating_sub(each.into()));
                // `most` is odd, so no product lies halfway.
                let rounded = light
                    .saturating_mul(unblackened)
                    .saturating_add(most >> 1_u32)
                    .checked_div(most)
                    .unwrap_or(0);
                cut(S::try_from(rounded).unwrap_or(white))
            })
        })
        .collect()
}

/// Read a master's EXIF `block`, as its decoder hands it over: from the header
/// of its TIFF on.
///
/// # Errors
///
/// The reader's, for a block that is malformed.
pub(crate) fn read_exif(block: &[u8]) -> Result<Exif, exif::Error> {
    Reader::new().read_raw(block.to_vec())
}

/// Whether an EXIF `block` says that the picture is Adobe RGB: its
/// interoperability index is `R03` (DCF 2.0, the optional colour space).
pub(crate) fn is_adobe_rgb(block: &[u8]) -> bool {
    read_exif(block).is_ok_and(|exif| {
        exif.get_field(Tag::InteroperabilityIndex, In::PRIMARY)
            .is_some_and(|field| {
                matches!(&field.value, Value::Ascii(texts)
                    if texts.first().is_some_and(|text| text == b"R03"))
            })
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{fs::File, io::Cursor};

    use rstest::rstest;
    use tiff::{decoder::Decoder, tags::Tag as TiffTag};

    use super::*;
    use crate::codec::{Step, tests::run};

    /// The committed picture, whose copy libvips labels.
    const PICTURE: &[u8] = include_bytes!("../../../tests/fixtures/rgb_plain.png");

    /// The bytes of a profile that the engine writes, to a multiple of four of
    /// them: the standard has no other length (ICC.1:2022, 7.2.1), and libvips
    /// puts no other profile in a PNG.
    pub(crate) fn encoded(profile: &ColorProfile) -> Vec<u8> {
        let mut bytes = profile.encode().expect("the engine writes its own profile");
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        let length = u32::try_from(bytes.len()).expect("it is short");
        *bytes.first_chunk_mut().expect("it has a header") = length.to_be_bytes();
        bytes
    }

    /// The sRGB profile that libvips has in it.
    fn srgb_of_libvips() -> Vec<u8> {
        let arguments = [
            "icc_export",
            "in.png",
            "out.png",
            "--output-profile",
            "srgb",
        ];
        let step = Step::program("vips", &arguments);
        let labelled =
            run(("in.png", PICTURE), &[step], "out.png").expect("libvips labels a picture");
        let reader = png::Decoder::new(Cursor::new(labelled))
            .read_info()
            .expect("it is a PNG");
        let profile = reader
            .info()
            .icc_profile
            .as_ref()
            .expect("it has a profile");
        profile.to_vec()
    }

    /// What the engine makes of a file that states this alone.
    fn conversion(statement: Statement, model: Model, depth: Depth) -> Conversion {
        Engine::default().conversion([statement], model, depth)
    }

    /// The statement of a profile of these `bytes`.
    fn of_profile(bytes: &[u8]) -> Statement {
        Statement::Profile(bytes.into())
    }

    /// A plain gamma of 2.2, which a PNG states as its inverse.
    const GAMMA_2_2: Statement = Statement::Gamma {
        gamma: 45_455,
        chromaticities: None,
    };

    /// sRGB is a profile no further than 1 from it: those of two makers are,
    /// and the nearest other one is not.
    #[rstest]
    #[case::of_libvips(of_profile(&srgb_of_libvips()), 0)]
    #[case::of_the_engine(of_profile(&encoded(&ColorProfile::new_srgb())), 0)]
    #[case::display_p3(of_profile(&encoded(&ColorProfile::new_display_p3())), 22)]
    #[case::adobe_rgb(of_profile(&encoded(&ColorProfile::new_adobe_rgb())), 36)]
    #[case::a_plain_gamma(GAMMA_2_2, 9)]
    fn a_profile_is_srgb_by_what_it_does(#[case] statement: Statement, #[case] furthest: u8) {
        let (profile, _) = statement.profile(Model::Rgb).expect("it is read");
        assert_eq!(furthest_from_srgb(&profile, Model::Rgb), Ok(furthest));
        let made = conversion(statement, Model::Rgb, Depth::Eight);
        assert_eq!(made.is_needed(), furthest > 1);
    }

    #[rstest]
    #[case(of_profile(&encoded(&ColorProfile::new_display_p3())), "Display P3")]
    #[case(Statement::AdobeRgbByExif, "Adobe RGB, by EXIF")]
    #[case(Statement::Srgb, "sRGB")]
    #[case(GAMMA_2_2, "a gamma of 2.20")]
    #[case(
        Statement::CodePoints { primaries: 12, transfer: 13, is_full_range: true },
        "code points 12 and 13 (cICP)"
    )]
    #[case(
        of_profile(&encoded(&ColorProfile::new_gray_with_gamma(1.8))),
        "a profile with no name"
    )]
    fn what_is_followed_is_named(#[case] statement: Statement, #[case] name: &str) {
        let is_gray = name == "a profile with no name";
        let model = if is_gray { Model::Gray } else { Model::Rgb };
        let made = conversion(statement, model, Depth::Eight);
        assert_eq!((made.followed(), made.unread()), (Some(name), None));
    }

    /// The name goes to a terminal, and is another's.
    #[test]
    fn a_name_has_no_control_characters() {
        let mut profile = ColorProfile::new_display_p3();
        profile.description = Some(ProfileText::PlainString("a\n\u{1b}[2Jb".to_owned()));
        assert_eq!(description(&profile), "a[2Jb");
    }

    #[rstest]
    #[case::no_colour(2, 13, true, "Unsupported color primaries, 2")]
    #[case::no_curve(1, 2, true, "Unsupported TRC 2")]
    #[case::narrow(1, 13, false, "its samples are of the narrow range")]
    fn code_points_of_no_colours_are_not_read(
        #[case] primaries: u8,
        #[case] transfer: u8,
        #[case] is_full_range: bool,
        #[case] why: &str,
    ) {
        let stated = Statement::CodePoints {
            primaries,
            transfer,
            is_full_range,
        };
        let made = conversion(stated, Model::Rgb, Depth::Eight);
        assert_eq!((made.followed(), made.unread()), (None, Some(why)));
    }

    /// The code points of Display P3 are its profile.
    #[test]
    fn code_points_convert_as_the_profile_of_the_same_colours() {
        let stated = Statement::CodePoints {
            primaries: 12,
            transfer: 13,
            is_full_range: true,
        };
        let profile = of_profile(&encoded(&ColorProfile::new_display_p3()));
        let samples: Vec<u8> = (0..=u8::MAX).flat_map(|each| [each, 90, !each]).collect();
        let [by_number, by_profile] = [stated, profile].map(|statement| {
            conversion(statement, Model::Rgb, Depth::Eight)
                .to_srgb(Samples::Eight(samples.clone()))
                .expect("they are whole pixels")
        });
        let apart = by_number.iter().zip(&by_profile);
        assert!(apart.map(|(one, other)| one.abs_diff(*other)).max() <= Some(1));
        assert_ne!(by_number, samples);
    }

    #[rstest]
    #[case::no_light([(31_270, 0), (64_000, 33_000), (30_000, 60_000), (15_000, 6000)])]
    #[case::one_point([(31_270, 32_900); 4])]
    #[case::one_line([(31_270, 32_900), (10_000, 10_000), (20_000, 20_000), (50_000, 50_000)])]
    #[case::one_upright_line(
        [(31_270, 32_900), (30_000, 10_000), (30_000, 20_000), (30_000, 50_000)]
    )]
    fn chromaticities_of_no_colours_are_not_read(#[case] chromaticities: [(u32, u32); 4]) {
        let stated = Statement::Gamma {
            gamma: 45_455,
            chromaticities: Some(chromaticities),
        };
        let made = conversion(stated, Model::Rgb, Depth::Eight);
        assert_eq!(made.unread(), Some("its chromaticities are of no colours"));
    }

    /// The number that a PNG has for each is 100,000 times it.
    #[test]
    fn the_chromaticities_of_a_png_are_its_primaries() {
        let stated = Statement::Gamma {
            gamma: 45_455,
            chromaticities: Some([
                (31_270, 32_900),
                (64_000, 33_000),
                (21_000, 71_000),
                (15_000, 6000),
            ]),
        };
        let (profile, _) = stated.profile(Model::Rgb).expect("they are of colours");
        let [made, right] =
            [profile, ColorProfile::new_adobe_rgb()].map(|each| each.colorant_matrix().v);
        for (own, other) in made.iter().flatten().zip(right.iter().flatten()) {
            assert!((own - other).abs() < 0.001_f64, "{made:?}, {right:?}");
        }
    }

    /// What no other setting of the engine gives: whole numbers in its steps are
    /// 1.4 from the exact blue of the first, and the ink is 2 off by any other
    /// way through its table than libvips's.
    #[test]
    fn a_conversion_is_within_one_of_the_right_colour() {
        let light = conversion(
            of_profile(&encoded(&ColorProfile::new_display_p3())),
            Model::Rgb,
            Depth::Eight,
        );
        let ink = conversion(of_profile(&profile_of_inks()), Model::Cmyk, Depth::Eight);
        for (made, stored, right) in [
            // By arithmetic in 64-bit floats.
            (light, vec![205, 245, 80], [194.4_f64, 246.5_f64, 13.6_f64]),
            // By libvips 8.19.0.
            (ink, vec![210, 60, 90, 51], [19.0_f64, 119.0_f64, 132.0_f64]),
        ] {
            let converted = made
                .to_srgb(Samples::Eight(stored))
                .expect("it is a whole pixel");
            let mut apart = converted.iter().zip(right);
            assert!(
                apart.all(|(sample, exact)| (f64::from(*sample) - exact).abs() <= 1.0_f64),
                "{converted:?}, {right:?}"
            );
        }
    }

    /// Of statements that cannot be read, it is the first that is told of.
    #[test]
    fn the_first_statement_that_is_not_read_is_told_of() {
        let narrow = Statement::CodePoints {
            primaries: 1,
            transfer: 13,
            is_full_range: false,
        };
        let made = Engine::default().conversion(
            [narrow, of_profile(b"no profile")],
            Model::Rgb,
            Depth::Eight,
        );
        assert_eq!(made.unread(), Some("its samples are of the narrow range"));
    }

    #[test]
    fn what_converts_debugs_as_the_depth_it_is_of() {
        assert_eq!(format!("{:?}", Engine::default()), "Engine { .. }");
        for (depth, name) in [(Depth::Eight, "Eight"), (Depth::Sixteen, "Sixteen")] {
            let made = conversion(Statement::AdobeRgbByExif, Model::Rgb, depth);
            assert_eq!(format!("{:?}", made.transform), format!("Some({name})"));
        }
    }

    /// What cannot be read is no statement: the next one is followed.
    #[test]
    fn the_first_statement_that_is_read_is_followed() {
        let broken = || of_profile(b"no profile");
        let engine = Engine::default();
        let made = engine.conversion(
            [broken(), Statement::AdobeRgbByExif],
            Model::Rgb,
            Depth::Eight,
        );
        assert_eq!(made.followed(), Some("Adobe RGB, by EXIF"));
        let none = engine.conversion([broken(), broken()], Model::Rgb, Depth::Eight);
        assert_eq!(none.unread(), Some("Invalid ICC profile"));
    }

    /// Alpha is no colour, and comes back as it is stored, at either depth.
    #[rstest]
    fn alpha_is_not_converted(#[values(Model::GrayAlpha, Model::RgbAlpha)] model: Model) {
        let colours = usize::from(model.samples()).saturating_sub(1);
        let stored: Vec<u8> = (0..=u8::MAX)
            .flat_map(|alpha| [vec![40; colours], vec![alpha]].concat())
            .collect();
        let deep = stored.iter().map(|each| u16::from_be_bytes([*each; 2]));
        for (depth, samples) in [
            (Depth::Eight, Samples::Eight(stored.clone())),
            (Depth::Sixteen, Samples::Sixteen(deep.collect())),
        ] {
            let made = conversion(Statement::AdobeRgbByExif, model, depth)
                .to_srgb(samples)
                .expect("they are whole pixels");
            let pixels = made.chunks(model.samples().into());
            let alphas: Vec<u8> = pixels.filter_map(<[u8]>::last).copied().collect();
            assert!(
                alphas.iter().copied().eq(0..=u8::MAX),
                "{model:?}, {depth:?}"
            );
            assert_ne!(made, stored, "{model:?}, {depth:?}");
        }
    }

    #[test]
    fn samples_of_another_depth_are_corrupt() {
        let made = conversion(Statement::AdobeRgbByExif, Model::Rgb, Depth::Sixteen);
        assert_eq!(
            made.to_srgb(Samples::Eight(vec![0; 3]))
                .map_err(|err| err.to_string()),
            Err(format!("corrupt master: {OTHER_DEPTH}"))
        );
    }

    #[test]
    fn part_of_a_pixel_is_corrupt() {
        let made = conversion(Statement::AdobeRgbByExif, Model::Rgb, Depth::Eight);
        let refusal = made
            .to_srgb(Samples::Eight(vec![0; 4]))
            .expect_err("a sample is over");
        assert!(
            refusal
                .to_string()
                .starts_with("corrupt master: colour conversion: ")
        );
    }

    /// The rule is of the file's depth, and the same for samples that nothing
    /// converts and for inks that no profile describes.
    #[rstest]
    #[case::stated_as_more(Depth::Sixteen, 99)]
    #[case::stated_as_8(Depth::SixteenOfEight, 100)]
    fn a_sample_of_16_bits_is_cut_by_the_depth_its_file_states(
        #[case] depth: Depth,
        #[case] right: u8,
    ) {
        // Its high byte is 99, and it is 99.6 of 255.
        let sample = 25_599;
        let gray = Engine::default().conversion(None, Model::Gray, depth);
        let stored = Samples::Sixteen(vec![sample]);
        assert_eq!(gray.at_8_bits(stored.clone()), [right]);
        assert_eq!(gray.to_srgb(stored).expect("it is a pixel"), [right]);
        let inks = Engine::default().conversion(None, Model::Cmyk, depth);
        let left = inks
            .to_srgb(Samples::Sixteen(vec![!sample, 0, u16::MAX, 0]))
            .expect("they are a pixel");
        assert_eq!(left, [right, u8::MAX, 0]);
    }

    /// Of a gray in Adobe RGB, whose curve is a power alone.
    #[test]
    fn a_converted_sample_stated_as_8_bits_is_the_nearest_to_the_right_colour() {
        let grays = (0..=u16::MAX).step_by(7);
        let stored = grays.clone().flat_map(|gray| [gray; 3]).collect();
        let made = conversion(Statement::AdobeRgbByExif, Model::Rgb, Depth::SixteenOfEight)
            .to_srgb(Samples::Sixteen(stored))
            .expect("they are whole pixels");
        for (gray, pixel) in grays.zip(made.as_chunks::<3>().0) {
            let light = (f64::from(gray) / 65_535.0_f64).powf(563.0_f64 / 256.0_f64);
            let curved = if light <= 0.003_130_8_f64 {
                12.92_f64 * light
            } else {
                1.055_f64.mul_add(light.powf(2.4_f64.recip()), -0.055_f64)
            };
            for level in pixel {
                let apart = curved.mul_add(255.0_f64, -f64::from(*level)).abs();
                assert!(apart < 0.55_f64, "{gray}: {pixel:?}, and {curved} is right");
            }
        }
    }

    /// A sample stated as 8 bits is taken at 16 where it is converted, and by its
    /// decoder's own rounding where it is not.
    #[rstest]
    #[case::converted(Some(Statement::AdobeRgbByExif), Model::Rgb, Depth::SixteenOfEight)]
    #[case::srgb(Some(Statement::Srgb), Model::Rgb, Depth::Eight)]
    #[case::not_stated(None, Model::Gray, Depth::Eight)]
    #[case::inks(None, Model::Cmyk, Depth::SixteenOfEight)]
    fn a_sample_stated_as_8_bits_is_taken_at_16_to_be_converted(
        #[case] stated: Option<Statement>,
        #[case] model: Model,
        #[case] taken: Depth,
    ) {
        let depth_of = |depth| {
            let engine = Engine::default();
            engine.conversion(stated.clone(), model, depth).depth()
        };
        assert_eq!(depth_of(Depth::SixteenOfEight), taken);
        assert_eq!(depth_of(Depth::Sixteen), Depth::Sixteen);
        assert_eq!(depth_of(Depth::Eight), Depth::Eight);
    }

    #[test]
    fn a_sample_of_16_bits_has_the_nearest_of_8() {
        for sample in 0..=u16::MAX {
            let right = (f64::from(sample) / 257.0_f64).round();
            assert_eq!(f64::from(nearest(sample)), right, "{sample}");
        }
    }

    /// The light that inks leave, at every value of an ink and of black.
    #[test]
    fn inks_leave_of_white_what_each_leaves_of_the_other() {
        let inks: Vec<u8> = (0..=u8::MAX)
            .flat_map(|black| (0..=u8::MAX).flat_map(move |ink| [ink, 0, 255, black]))
            .collect();
        let left = left_of_white(&inks, u8::MAX, identity);
        for (pixel, light) in inks.as_chunks::<4>().0.iter().zip(left.as_chunks::<3>().0) {
            let [ink, _, _, black] = pixel.map(|each| 255.0_f64 - f64::from(each));
            let right = (ink * black / 255.0_f64).round();
            assert_eq!(light.map(f64::from), [right, black, 0.0_f64], "{pixel:?}");
        }
        let deep = [0, u16::MAX, 0x8000, 257];
        // 65,278 and 32,639 at 16 bits.
        assert_eq!(left_of_white(&deep, u16::MAX, high_byte), [254, 0, 127]);
    }

    /// The last few conversions are kept, and one more takes the place of the
    /// one asked for longest ago.
    #[test]
    fn an_engine_keeps_the_last_conversions() {
        let engine = Engine::default();
        let of = |gamma| {
            let stated = Statement::Gamma {
                gamma,
                chromaticities: None,
            };
            let made = engine.conversion([stated], Model::Rgb, Depth::Eight);
            match made.transform {
                Some(Transform::Eight(transform)) => Some(transform),
                Some(Transform::Sixteen(_)) | None => None,
            }
            .expect("it is converted at 8 bits")
        };
        let first = of(30_000);
        assert!(Arc::ptr_eq(&first, &of(30_000)));
        for gamma in 30_001..=30_007 {
            drop(of(gamma));
        }
        assert!(Arc::ptr_eq(&first, &of(30_000)), "eight are kept");
        for gamma in 40_001..=40_008 {
            drop(of(gamma));
        }
        assert!(!Arc::ptr_eq(&first, &of(30_000)), "and no more");
    }

    /// The profile of the committed CMYK master.
    fn profile_of_inks() -> Vec<u8> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/tiff_cmyk.tif"
        );
        let file = File::open(path).expect("the fixture opens");
        Decoder::new(file)
            .and_then(|mut decoder| decoder.get_tag_u8_vec(TiffTag::IccProfile))
            .expect("the fixture has a profile")
    }

    /// A profile may have the table of the perceptual intent alone, which then
    /// stands for every other.
    #[test]
    fn a_profile_with_one_table_is_followed_by_it() {
        let profile = profile_of_inks();
        let mut alone = profile.clone();
        let entry = alone
            .windows(4)
            .position(|name| name == b"A2B1")
            .expect("it has the table");
        for byte in alone.iter_mut().skip(entry).take(4) {
            *byte = b'-';
        }
        let inks: Vec<u8> = (0..=u8::MAX).flat_map(|ink| [ink, 90, !ink, 20]).collect();
        let [both, one] = [profile, alone].map(|bytes| {
            let made = conversion(of_profile(&bytes), Model::Cmyk, Depth::Eight);
            assert_eq!(made.followed(), Some("Chemical proof"));
            made.to_srgb(Samples::Eight(inks.clone()))
                .expect("they are whole pixels")
        });
        // The two tables of this profile are the same.
        assert_eq!(both, one);
    }

    /// A profile of these tags, each of a name and its contents.
    fn made_of(tags: &[([u8; 4], &[u8])]) -> Vec<u8> {
        let mut profile = encoded(&ColorProfile::new_srgb());
        profile.truncate(128);
        let number = |length: usize| u32::try_from(length).expect("it is short").to_be_bytes();
        profile.extend(number(tags.len()));
        let mut at = tags.len().saturating_mul(12).saturating_add(132);
        for (name, contents) in tags {
            profile.extend([*name, number(at), number(contents.len())].concat());
            at = at.saturating_add(contents.len());
        }
        for (_, contents) in tags {
            profile.extend(*contents);
        }
        profile
    }

    #[test]
    fn a_tag_that_is_there_twice_is_not_read() {
        let twice = made_of(&[(*b"rTRC", b"curv"), (*b"rTRC", b"curv")]);
        assert_eq!(
            with_one_text_a_tag(&twice),
            Err("it has a tag twice".to_owned())
        );
    }

    /// Every translation after the first may be the same long text again.
    #[test]
    fn a_text_is_read_in_its_first_translation_alone() {
        let translation = [b"enUS", &4_u32.to_be_bytes()[..], &40_u32.to_be_bytes()].concat();
        let head = [
            b"mluc\0\0\0\0",
            &2_u32.to_be_bytes()[..],
            &12_u32.to_be_bytes(),
        ]
        .concat();
        let text = [head, translation.repeat(2), b"\0a\0b".to_vec()].concat();
        let profile = made_of(&[(*b"desc", &text), (*b"cprt", b"text\0\0\0\0ours")]);
        let bounded = with_one_text_a_tag(&profile).expect("each tag is there once");
        let read = ColorProfile::new_from_slice(&bounded).expect("the engine reads it");
        let texts = match read.description {
            Some(ProfileText::Localizable(texts)) => texts,
            Some(ProfileText::PlainString(_) | ProfileText::Description(_)) | None => Vec::new(),
        };
        let values: Vec<_> = texts.iter().map(|each| each.value.as_str()).collect();
        assert_eq!(values, ["ab"]);
    }

    /// An EXIF block whose interoperability index is `index`: a TIFF whose
    /// first directory leads to that of EXIF, and that one to the last.
    pub(crate) fn exif_naming(index: [u8; 3]) -> Vec<u8> {
        let entry = |tag: u16, kind: u16, count: u32, value: [u8; 4]| {
            let numbers = [1_u16, tag, kind].map(u16::to_le_bytes).concat();
            [
                numbers,
                count.to_le_bytes().to_vec(),
                value.to_vec(),
                vec![0; 4],
            ]
            .concat()
        };
        let [first, second, third] = index;
        [
            b"II*\0\x08\0\0\0".to_vec(),
            entry(0x8769, 4, 1, 26_u32.to_le_bytes()),
            entry(0xA005, 4, 1, 44_u32.to_le_bytes()),
            entry(1, 2, 4, [first, second, third, 0]),
        ]
        .concat()
    }

    #[test]
    fn an_exif_block_says_adobe_rgb_by_its_index() {
        assert!(is_adobe_rgb(&exif_naming(*b"R03")));
        assert!(!is_adobe_rgb(&exif_naming(*b"R98")));
        assert!(!is_adobe_rgb(b"no block"));
    }
}
