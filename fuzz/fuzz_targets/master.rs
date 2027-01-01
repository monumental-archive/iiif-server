// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What the nine `master_*` targets share: one decoder boundary each, where
//! hostile bytes may be rejected, never panic. A master that opens is served
//! through the full pipeline (decode → resize → mirror → rotate → quality →
//! encode).
//!
//! Bytes of a kind that another target is for are passed over before anything
//! decodes them, so each search spends its time, and grows its corpus, on its
//! own decoder alone.
//!
//! The input is a master, and its last eight bytes are also the request made
//! of it. A JP2 file holds them in a `free` box at its end; a master of any
//! other kind is read the same with eight bytes after it.
//! Of a master of several pages, the byte before those is the page.

use core::num::NonZero;
use std::io;

use iiif_core::{
    codec::{
        CodecError, DEFAULT_MAX_DECODE_PIXELS, MasterKind, count_pages, kind_by_signature,
        open_master, open_page,
    },
    colour::Engine,
    encode::JpegQuality,
    eval::evaluate,
    grammar::{Format, ImageRequest, Quality, Region, Rotation, Size, SizeKind},
    info::Limits,
    pipeline::execute,
};

/// The most pixels a master without tiles may have. Such a master is decoded
/// whole, or in strips each of which may be the whole of it, so its cost is its
/// size by design, and the server's own ceiling for it is by default sixteen
/// times this one or more. The harness's own limit, so that one input stays
/// quick.
///
/// A master with tiles has no such limit. Its cost is meant to follow what is
/// asked of it, which [`MAX_SIDE`] bounds, so a small file that declares a huge
/// picture and is slow to serve is a fault to find.
const MAX_PIXELS: u64 = 16_000_000;

/// The longest side of an output. The harness's own limit, so that every
/// output stays small.
const MAX_SIDE: NonZero<u32> = NonZero::<u32>::MIN.saturating_add(255);

/// The targets, each named for the kinds of master that one decoder reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    /// `master_tiff`.
    Tiff,
    /// `master_jpeg2000`.
    Jpeg2000,
    /// `master_jpeg`.
    Jpeg,
    /// `master_png`.
    Png,
    /// `master_gif`.
    Gif,
    /// `master_webp`.
    Webp,
    /// `master_bmp`.
    Bmp,
    /// `master_pnm`.
    Pnm,
    /// `master_jxl`.
    JpegXl,
}

impl Target {
    /// The target that a `kind` of master is for. A kind added to `iiif-core`
    /// does not compile here until it has one.
    const fn of(kind: MasterKind) -> Self {
        match kind {
            MasterKind::Tiff => Self::Tiff,
            MasterKind::Jp2
            | MasterKind::Jph
            | MasterKind::Jpeg2000Codestream
            | MasterKind::Htj2kCodestream => Self::Jpeg2000,
            MasterKind::Jpeg => Self::Jpeg,
            MasterKind::Png => Self::Png,
            MasterKind::Gif => Self::Gif,
            MasterKind::Webp => Self::Webp,
            MasterKind::Bmp => Self::Bmp,
            MasterKind::Pnm => Self::Pnm,
            MasterKind::JpegXl => Self::JpegXl,
        }
    }
}

/// Serve the master and the request that `data` is, where the master is of a
/// kind that `target` is for.
///
/// # Panics
///
/// The decoder or the pipeline does, or a page that was counted is not there:
/// each is a fault the search is for.
pub(crate) fn serve(target: Target, data: &[u8]) {
    let Some(&[place, x, y, across, down, wide, high, resizing, output]) = data.last_chunk() else {
        return;
    };
    let mut file = io::Cursor::new(data.to_vec());
    if !matches!(kind_by_signature(&mut file), Ok(Some(kind)) if Target::of(kind) == target) {
        return;
    }
    let engine = Engine::default();
    let opened = match count_pages(&mut file) {
        Ok(count) if count > NonZero::<u32>::MIN => {
            let page = NonZero::<u32>::MIN.saturating_add(u32::from(place) % count);
            open_page(file, page, &engine)
        }
        _ => open_master(file, DEFAULT_MAX_DECODE_PIXELS, &engine),
    };
    assert!(
        !matches!(opened, Err(CodecError::NoSuchPage)),
        "a page that was counted is not there"
    );
    let Ok(mut master) = opened else {
        return;
    };
    let (width, height) = master.dimensions();
    let area = NonZero::<u64>::from(width).saturating_mul(height.into());
    if master.describe().tiles.is_empty() && area.get() > MAX_PIXELS {
        return;
    }

    // A corner is 0 to 255 parts of a side in 256, and a length 1 to 256.
    let parts = |byte: u8| u32::from(byte).saturating_add(1);
    let pixels = |side: NonZero<u32>, share: u32| side.get().saturating_mul(share) / 256;
    let percent = |share: u32| f64::from(share) * 100.0_f64 / 256.0_f64;
    let region = match output & 3 {
        0 => Region::Full,
        1 => Region::Square,
        2 => Region::Pixels {
            x: pixels(width, x.into()),
            y: pixels(height, y.into()),
            width: pixels(width, parts(across)).max(1),
            height: pixels(height, parts(down)).max(1),
        },
        _ => Region::Percent {
            x: percent(x.into()),
            y: percent(y.into()),
            width: percent(parts(across)),
            height: percent(parts(down)),
        },
    };
    let kind = match resizing & 7 {
        0 => SizeKind::Width(parts(wide)),
        1 => SizeKind::Height(parts(high)),
        2 => SizeKind::Percent(parts(wide).into()),
        3 => SizeKind::WidthHeight(parts(wide), parts(high)),
        4 => SizeKind::Confined(parts(wide), parts(high)),
        _ => SizeKind::Max,
    };
    // The grammar takes a percentage over 100 with the `^` flag alone.
    let enlarges = matches!(kind, SizeKind::Percent(share) if share > 100.0_f64);
    let size = Size::new(resizing & 8 != 0 || enlarges, kind);
    let sixteenths = f64::from(resizing >> 4_u32);
    let rotation = Rotation::new(output & 4 != 0, sixteenths * 22.5_f64);
    let quality = match (output >> 3_u32) & 3 {
        0 => Quality::Default,
        1 => Quality::Color,
        2 => Quality::Gray,
        _ => Quality::Bitonal,
    };
    let format = match output >> 5_u32 {
        0 => Format::Jpg,
        1 => Format::Tif,
        2 => Format::Png,
        3 => Format::Gif,
        4 => Format::Jp2,
        5 => Format::Pdf,
        _ => Format::Webp,
    };

    let limits = Limits::new(MAX_SIDE, MAX_SIDE, NonZero::<u64>::MAX);
    let request = ImageRequest::new(region, size, rotation, quality, format);
    if let Ok(plan) = evaluate(&request, width, height, master.layout(), limits) {
        // The byte also says how wide a region is; what is no quality is the default.
        let jpeg_quality = JpegQuality::new(across).unwrap_or(JpegQuality::DEFAULT);
        drop(execute(master.as_mut(), &plan, jpeg_quality));
    }
}
