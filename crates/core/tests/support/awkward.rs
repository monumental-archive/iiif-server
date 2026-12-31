// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Masters of awkward shapes, built in memory: one row, one column, and few
//! pixels in tiles made for more. Each sample says where it is.

use core::{error::Error, fmt};

use j2k::{
    J2kFileWrapOptions, J2kLosslessEncodeOptions, J2kLosslessSamples, encode_j2k_lossless,
    wrap_j2k_codestream,
};
use tiff::tags::PhotometricInterpretation;

use crate::tiled_tiff::{TiledImage, tiled_tiff};

/// Each side a master may have. A pair is awkward where one of the two is
/// [`SHORT`] at most.
const SIDES: [u16; 5] = [1, 2, 3, 7, 3000];

/// The longest side that makes a pair awkward.
const SHORT: u16 = 3;

/// Whether a picture has colours.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Colours {
    /// One channel.
    Gray,
    /// Red, green and blue.
    Rgb,
}

impl Colours {
    /// How many samples a pixel has.
    const fn channels(self) -> u8 {
        match self {
            Self::Gray => 1,
            Self::Rgb => 3,
        }
    }

    /// What a TIFF says its samples mean.
    const fn of_tiff(self) -> PhotometricInterpretation {
        match self {
            Self::Gray => PhotometricInterpretation::BlackIsZero,
            Self::Rgb => PhotometricInterpretation::RGB,
        }
    }
}

impl fmt::Display for Colours {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Gray => "gray",
            Self::Rgb => "colour",
        })
    }
}

/// What a master is, but for its shape.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Kind {
    /// A PNG.
    Png(Colours),
    /// A JPEG.
    Jpeg(Colours),
    /// A TIFF of one level.
    TiledTiff(Colours),
    /// A TIFF of two levels: the picture, and one of half its size.
    PyramidTiff(Colours),
    /// A JP2.
    Jp2(Colours),
    /// A PNG of a palette of six colours, for a picture of 2×3.
    PalettePng,
    /// A PNG of black under an alpha.
    GrayAndAlphaPng,
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Png(colours) => write!(f, "{colours} PNG"),
            Self::Jpeg(colours) => write!(f, "{colours} JPEG"),
            Self::TiledTiff(colours) => write!(f, "{colours} tiled TIFF"),
            Self::PyramidTiff(colours) => write!(f, "{colours} pyramid TIFF"),
            Self::Jp2(colours) => write!(f, "{colours} JP2"),
            Self::PalettePng => f.write_str("palette PNG"),
            Self::GrayAndAlphaPng => f.write_str("gray and alpha PNG"),
        }
    }
}

/// A master of an awkward shape.
#[derive(Debug, Clone)]
pub(crate) struct AwkwardMaster {
    /// Its shape, its format and its colours, for a message.
    pub name: String,
    /// The samples of the picture it holds, served whole, or `None` where the
    /// file keeps an approximation of them.
    pub samples: Option<Vec<u8>>,
    /// The file.
    pub file: Vec<u8>,
}

/// The sample of a channel at `x`, `y`: no two pixels that touch are alike,
/// and no two channels of one pixel.
const fn sample_at(x: u16, y: u16, channel: u8) -> u8 {
    let [column, ..] = x.to_le_bytes();
    let [row, ..] = y.to_le_bytes();
    column
        .wrapping_mul(31)
        .wrapping_add(row.wrapping_mul(57))
        .wrapping_add(channel.wrapping_mul(83))
}

/// The samples of a picture, `channels` to a pixel.
fn samples((width, height): (u16, u16), channels: u8) -> Vec<u8> {
    (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| (0..channels).map(move |channel| sample_at(x, y, channel)))
        .collect()
}

/// A PNG of 8-bit samples, with a palette where it has one.
///
/// # Errors
///
/// The encoder refuses the samples.
fn png_of(
    (width, height): (u16, u16),
    color: png::ColorType,
    palette: Option<&[u8]>,
    samples: &[u8],
) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, width.into(), height.into());
    encoder.set_color(color);
    encoder.set_depth(png::BitDepth::Eight);
    if let Some(colours) = palette {
        encoder.set_palette(colours);
    }
    let mut writer = encoder.write_header()?;
    writer.write_image_data(samples)?;
    writer.finish()?;
    Ok(file)
}

/// The tiles of a picture that takes one source pixel in `step`.
fn tiles(size: (u16, u16), channels: u8, step: u16) -> Vec<Vec<u8>> {
    let planes: Vec<_> = (0..channels)
        .map(|channel| {
            let sample =
                |x: u16, y: u16| sample_at(x.saturating_mul(step), y.saturating_mul(step), channel);
            TiledImage::gray(size, sample).tiles
        })
        .collect();
    let count = planes.first().map_or(0, Vec::len);
    (0..count)
        .map(|number| {
            let of_tile: Vec<_> = planes
                .iter()
                .filter_map(|plane| plane.get(number))
                .collect();
            let length = of_tile.first().map_or(0, |tile| tile.len());
            (0..length)
                .flat_map(|at| of_tile.iter().filter_map(move |tile| tile.get(at)))
                .copied()
                .collect()
        })
        .collect()
}

/// The picture as an image of a TIFF.
fn full_size(size: (u16, u16), colours: Colours) -> TiledImage {
    TiledImage {
        color: colours.of_tiff(),
        samples: colours.channels().into(),
        tiles: tiles(size, colours.channels(), 1),
        ..TiledImage::gray(size, |_, _| 0)
    }
}

/// The picture at half its size, as `vips tiffsave --pyramid` writes it.
fn half_size((width, height): (u16, u16), colours: Colours) -> TiledImage {
    let half = (width / 2, height / 2);
    TiledImage {
        color: colours.of_tiff(),
        samples: colours.channels().into(),
        tiles: tiles(half, colours.channels(), 2),
        ..TiledImage::reduced(half, 0)
    }
}

/// A lossless JP2.
///
/// # Errors
///
/// The encoder refuses the samples.
fn jp2_of(
    (width, height): (u16, u16),
    channels: u8,
    data: &[u8],
) -> Result<Vec<u8>, Box<dyn Error>> {
    let picture = J2kLosslessSamples {
        data,
        width: width.into(),
        height: height.into(),
        components: channels.into(),
        bit_depth: 8,
        signed: false,
    };
    let encoded = encode_j2k_lossless(picture, &J2kLosslessEncodeOptions::default())?;
    Ok(wrap_j2k_codestream(
        &encoded.codestream,
        J2kFileWrapOptions::jp2(),
    )?)
}

/// Every awkward shape, a master's width and height in pixels, with each kind
/// of master there is of it: each format, gray and in colour, a pyramid only
/// where neither side of its half is zero. Of 2×3 there are two more: a PNG of
/// a palette and one of gray with alpha.
pub(crate) fn awkward_masters() -> impl Iterator<Item = ((u16, u16), Kind)> {
    SIDES
        .iter()
        .flat_map(|&width| SIDES.iter().map(move |&height| (width, height)))
        .filter(|&(width, height)| width.min(height) <= SHORT)
        .flat_map(|shape| kinds_of(shape).into_iter().map(move |kind| (shape, kind)))
}

/// Each kind of master there is of this shape.
fn kinds_of(shape: (u16, u16)) -> Vec<Kind> {
    let mut kinds = Vec::new();
    for colours in [Colours::Gray, Colours::Rgb] {
        kinds.extend([Kind::Png, Kind::Jpeg, Kind::TiledTiff, Kind::Jp2].map(|kind| kind(colours)));
        if shape.0.min(shape.1) > 1 {
            kinds.push(Kind::PyramidTiff(colours));
        }
    }
    if shape == (2, 3) {
        kinds.extend([Kind::PalettePng, Kind::GrayAndAlphaPng]);
    }
    kinds
}

/// The master of this shape and kind.
///
/// # Errors
///
/// An encoder refuses the picture.
pub(crate) fn master_of((size, kind): ((u16, u16), Kind)) -> Result<AwkwardMaster, Box<dyn Error>> {
    let (shown, file) = match kind {
        Kind::Png(colours) => {
            let data = samples(size, colours.channels());
            let color = match colours {
                Colours::Gray => png::ColorType::Grayscale,
                Colours::Rgb => png::ColorType::Rgb,
            };
            let file = png_of(size, color, None, &data)?;
            (Some(data), file)
        }
        Kind::Jpeg(colours) => {
            let data = samples(size, colours.channels());
            let color = match colours {
                Colours::Gray => jpeg_encoder::ColorType::Luma,
                Colours::Rgb => jpeg_encoder::ColorType::Rgb,
            };
            let mut file = Vec::new();
            jpeg_encoder::Encoder::new(&mut file, 90).encode(&data, size.0, size.1, color)?;
            (None, file)
        }
        Kind::TiledTiff(colours) => (
            Some(samples(size, colours.channels())),
            tiled_tiff(&[full_size(size, colours)])?,
        ),
        Kind::PyramidTiff(colours) => (
            Some(samples(size, colours.channels())),
            tiled_tiff(&[full_size(size, colours), half_size(size, colours)])?,
        ),
        Kind::Jp2(colours) => {
            let data = samples(size, colours.channels());
            let file = jp2_of(size, colours.channels(), &data)?;
            (Some(data), file)
        }
        Kind::PalettePng => {
            let colours = samples((6, 1), 3);
            // The palette's last colour first, so that a place is no colour's.
            let places = [5, 4, 3, 2, 1, 0];
            let shown: Vec<_> = colours.as_chunks::<3>().0.iter().rev().copied().collect();
            let file = png_of(size, png::ColorType::Indexed, Some(&colours), &places)?;
            (Some(shown.into_flattened()), file)
        }
        Kind::GrayAndAlphaPng => {
            // Black everywhere: over white, a pixel is what its alpha leaves.
            let alphas = samples(size, 1);
            let black: Vec<_> = alphas.iter().flat_map(|&alpha| [0, alpha]).collect();
            let over_white = alphas.iter().map(|&alpha| !alpha).collect();
            let file = png_of(size, png::ColorType::GrayscaleAlpha, None, &black)?;
            (Some(over_white), file)
        }
    };
    Ok(AwkwardMaster {
        name: format!("{}×{} {kind}", size.0, size.1),
        samples: shown,
        file,
    })
}
