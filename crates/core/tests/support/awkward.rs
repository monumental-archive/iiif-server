// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Masters of awkward shapes, built in memory: one row, one column, and few
//! pixels in tiles made for more. Each sample says where it is.

use core::error::Error;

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

/// The images of a TIFF pyramid: the picture, and one of half its size where
/// neither side of that is zero, as `vips tiffsave --pyramid` writes them.
fn pyramid(size: (u16, u16), channels: u8) -> Vec<TiledImage> {
    let coloured = |image: TiledImage, step| TiledImage {
        color: if channels == 1 {
            PhotometricInterpretation::BlackIsZero
        } else {
            PhotometricInterpretation::RGB
        },
        samples: channels.into(),
        tiles: tiles(image.size, channels, step),
        ..image
    };
    let half = (size.0 / 2, size.1 / 2);
    let mut images = vec![coloured(TiledImage::gray(size, |_, _| 0), 1)];
    if half.0 > 0 && half.1 > 0 {
        images.push(coloured(TiledImage::reduced(half, 0), 2));
    }
    images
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

/// Every awkward shape: a master's width and height in pixels.
pub(crate) fn awkward_shapes() -> impl Iterator<Item = (u16, u16)> {
    SIDES
        .iter()
        .flat_map(|&width| SIDES.iter().map(move |&height| (width, height)))
        .filter(|&(width, height)| width.min(height) <= SHORT)
}

/// A master of this shape in each format, gray and in colour. Of 2×3 there
/// are two more: a PNG of a palette and one of gray with alpha.
///
/// # Errors
///
/// An encoder refuses a picture.
pub(crate) fn masters_of(size: (u16, u16)) -> Result<Vec<AwkwardMaster>, Box<dyn Error>> {
    let mut masters = Vec::new();
    let mut add = |kind: &str, whole: Option<&[u8]>, file| {
        let name = format!("{}×{} {kind}", size.0, size.1);
        masters.push(AwkwardMaster {
            name,
            samples: whole.map(<[u8]>::to_vec),
            file,
        });
    };
    for (channels, colours, png_color, jpeg_color) in [
        (
            1,
            "gray",
            png::ColorType::Grayscale,
            jpeg_encoder::ColorType::Luma,
        ),
        (
            3,
            "colour",
            png::ColorType::Rgb,
            jpeg_encoder::ColorType::Rgb,
        ),
    ] {
        let data = samples(size, channels);
        let png = png_of(size, png_color, None, &data)?;
        add(&format!("{colours} PNG"), Some(&data), png);
        let mut jpeg = Vec::new();
        jpeg_encoder::Encoder::new(&mut jpeg, 90).encode(&data, size.0, size.1, jpeg_color)?;
        add(&format!("{colours} JPEG"), None, jpeg);
        let levels = pyramid(size, channels);
        let one_level = levels.get(..1).ok_or("a pyramid has a base")?;
        let tiled = tiled_tiff(one_level)?;
        add(&format!("{colours} tiled TIFF"), Some(&data), tiled);
        // Where it has no second level, it is the one above.
        if levels.len() > 1 {
            let file = tiled_tiff(&levels)?;
            add(&format!("{colours} pyramid TIFF"), Some(&data), file);
        }
        let jp2 = jp2_of(size, channels, &data)?;
        add(&format!("{colours} JP2"), Some(&data), jp2);
    }
    if size == (2, 3) {
        let colours = samples((6, 1), 3);
        // The palette's last colour first, so that a place is no colour's.
        let places = [5, 4, 3, 2, 1, 0];
        let shown: Vec<_> = colours.as_chunks::<3>().0.iter().rev().copied().collect();
        let indexed = png_of(size, png::ColorType::Indexed, Some(&colours), &places)?;
        add("palette PNG", Some(shown.as_flattened()), indexed);
        // Black everywhere: over white, a pixel is what its alpha leaves.
        let alphas = samples(size, 1);
        let black: Vec<_> = alphas.iter().flat_map(|&alpha| [0, alpha]).collect();
        let over_white: Vec<_> = alphas.iter().map(|&alpha| !alpha).collect();
        let with_alpha = png_of(size, png::ColorType::GrayscaleAlpha, None, &black)?;
        add("gray and alpha PNG", Some(&over_white), with_alpha);
    }
    Ok(masters)
}
