// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Tiled TIFFs built in memory, for the masters no committed
//! fixture is.

use std::io;

use tiff::{
    TiffResult,
    encoder::TiffEncoder,
    tags::{
        CompressionMethod, PhotometricInterpretation, PlanarConfiguration, Predictor, SampleFormat,
        Tag,
    },
};

/// One image of a TIFF.
pub(crate) struct TiledImage {
    /// What the file says the image is, if it says: `NewSubfileType`, whose
    /// bit 0 marks a reduced-resolution version of another image.
    pub kind: Option<u32>,
    /// Width and height in pixels.
    pub size: (u16, u16),
    /// A tile's width and height in pixels, each a multiple of 16.
    pub tile: (u16, u16),
    /// What the samples of a pixel mean.
    pub color: PhotometricInterpretation,
    /// Samples to a pixel.
    pub samples: u16,
    /// What the sample after a pixel's colour is, where there is one:
    /// `ExtraSamples`, 0 being unspecified and 2 unassociated alpha.
    pub extra: Option<u16>,
    /// Bits to a sample.
    pub bits: u16,
    /// What kind of number a sample is.
    pub format: SampleFormat,
    /// Whether a tile holds whole pixels or one sample of each.
    pub planes: PlanarConfiguration,
    /// How the file says the tiles are compressed. They are written as they
    /// are given.
    pub compression: CompressionMethod,
    /// What the file says was done to the samples before that.
    pub predictor: Predictor,
    /// Each tile's bytes, padding included, in the order the file numbers
    /// them.
    pub tiles: Vec<Vec<u8>>,
}

impl TiledImage {
    /// An 8-bit gray image in 16 px tiles, `sample` giving the value at each column
    /// and row. The file does not say what it is.
    pub(crate) fn gray((width, height): (u16, u16), sample: impl Fn(u16, u16) -> u8) -> Self {
        let tiles = (0..height)
            .step_by(16)
            .flat_map(|top| (0..width).step_by(16).map(move |left| (left, top)))
            .map(|(left, top)| {
                (top..)
                    .take(16)
                    .flat_map(|y| (left..).take(16).map(move |x| (x, y)))
                    .map(|(x, y)| sample(x, y))
                    .collect()
            })
            .collect();
        Self {
            kind: None,
            size: (width, height),
            tile: (16, 16),
            color: PhotometricInterpretation::BlackIsZero,
            samples: 1,
            extra: None,
            bits: 8,
            format: SampleFormat::Uint,
            planes: PlanarConfiguration::Chunky,
            compression: CompressionMethod::None,
            predictor: Predictor::None,
            tiles,
        }
    }

    /// A gray image, every sample `value`, marked as a reduced version of
    /// the image before it.
    pub(crate) fn reduced(size: (u16, u16), value: u8) -> Self {
        Self {
            kind: Some(1),
            ..Self::gray(size, |_, _| value)
        }
    }
}

/// A TIFF file of `images`, chained in the order given.
///
/// # Errors
///
/// The encoder refuses a value it is given.
pub(crate) fn tiled_tiff(images: &[TiledImage]) -> TiffResult<Vec<u8>> {
    let mut file = io::Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut file)?;
    for image in images {
        let mut directory = encoder.image_directory()?;
        let mut offsets = Vec::new();
        let mut lengths = Vec::new();
        for tile in &image.tiles {
            let offset = directory.write_data(tile.as_slice())?;
            offsets.push(u32::try_from(offset)?);
            lengths.push(u32::try_from(tile.len())?);
        }
        if let Some(kind) = image.kind {
            directory.write_tag(Tag::NewSubfileType, kind)?;
        }
        if let Some(extra) = image.extra {
            directory.write_tag(Tag::ExtraSamples, extra)?;
        }
        for (tag, value) in [
            (Tag::ImageWidth, image.size.0),
            (Tag::ImageLength, image.size.1),
            (Tag::Compression, image.compression.to_u16()),
            (Tag::Predictor, image.predictor.to_u16()),
            (Tag::PhotometricInterpretation, image.color.to_u16()),
            (Tag::SamplesPerPixel, image.samples),
            (Tag::PlanarConfiguration, image.planes.to_u16()),
            (Tag::TileWidth, image.tile.0),
            (Tag::TileLength, image.tile.1),
        ] {
            directory.write_tag(tag, value)?;
        }
        let samples = usize::from(image.samples);
        directory.write_tag(Tag::BitsPerSample, vec![image.bits; samples].as_slice())?;
        let format = vec![image.format.to_u16(); samples];
        directory.write_tag(Tag::SampleFormat, format.as_slice())?;
        // Chroma at full resolution: read for YCbCr alone.
        directory.write_tag(Tag::ChromaSubsampling, &[1_u16; 2][..])?;
        directory.write_tag(Tag::TileOffsets, offsets.as_slice())?;
        directory.write_tag(Tag::TileByteCounts, lengths.as_slice())?;
        directory.finish()?;
    }
    Ok(file.into_inner())
}
