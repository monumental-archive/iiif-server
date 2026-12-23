// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Uncompressed tiled TIFFs built in memory, for the masters no committed
//! fixture is.

use std::io;

use tiff::{
    TiffResult,
    encoder::TiffEncoder,
    tags::{CompressionMethod, PhotometricInterpretation, PlanarConfiguration, Tag},
};

/// One image of a TIFF, eight bits to a sample.
pub(crate) struct TiledImage {
    /// Width and height in pixels.
    pub size: (u16, u16),
    /// A tile's width and height in pixels, each a multiple of 16.
    pub tile: (u16, u16),
    /// What the samples of a pixel mean.
    pub color: PhotometricInterpretation,
    /// Samples to a pixel.
    pub samples: u16,
    /// Whether a tile holds whole pixels or one sample of each.
    pub planes: PlanarConfiguration,
    /// Each tile's bytes, padding included, in the order the file numbers
    /// them.
    pub tiles: Vec<Vec<u8>>,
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
        for (tag, value) in [
            (Tag::ImageWidth, image.size.0),
            (Tag::ImageLength, image.size.1),
            (Tag::Compression, CompressionMethod::None.to_u16()),
            (Tag::PhotometricInterpretation, image.color.to_u16()),
            (Tag::SamplesPerPixel, image.samples),
            (Tag::PlanarConfiguration, image.planes.to_u16()),
            (Tag::TileWidth, image.tile.0),
            (Tag::TileLength, image.tile.1),
        ] {
            directory.write_tag(tag, value)?;
        }
        let bits = vec![8_u16; usize::from(image.samples)];
        directory.write_tag(Tag::BitsPerSample, bits.as_slice())?;
        // Chroma at full resolution: read for YCbCr alone.
        directory.write_tag(Tag::ChromaSubsampling, &[1_u16; 2][..])?;
        directory.write_tag(Tag::TileOffsets, offsets.as_slice())?;
        directory.write_tag(Tag::TileByteCounts, lengths.as_slice())?;
        directory.finish()?;
    }
    Ok(file.into_inner())
}
