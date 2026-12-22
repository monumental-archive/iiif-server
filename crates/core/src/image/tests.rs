// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What only this crate can reach: the checks in [`Raster::blit`], whose
//! [`CopyRect`] cannot be built outside it, the buffer sizes, and the
//! transforms of rasters no master yields.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

use super::*;

/// The right-hand pixel of a 2×1 raster.
const RIGHT: CopyRect = CopyRect {
    src_x: 1,
    src_y: 0,
    width: 1,
    height: 1,
};

#[test]
fn blit_copies_between_rasters_of_one_layout() {
    let src = Raster::new(2, 1, Layout::Rgb8, vec![1, 2, 3, 4, 5, 6]);
    let mut dst = Raster::new(2, 1, Layout::Rgb8, vec![0; 6]);
    assert_eq!(dst.blit(&src, RIGHT, 0, 0), Ok(()));
    assert_eq!(dst.data(), [4, 5, 6, 0, 0, 0]);
}

#[test]
fn blit_refuses_another_layout() {
    let src = Raster::new(2, 1, Layout::Rgb8, vec![1, 2, 3, 4, 5, 6]);
    let mut dst = Raster::new(2, 1, Layout::Gray8, vec![7, 8]);
    assert_eq!(
        dst.blit(&src, RIGHT, 0, 0),
        Err(RasterError(
            "blit between different pixel layouts".to_owned()
        ))
    );
    assert_eq!(dst.data(), [7, 8]);
}

#[test]
fn blit_of_an_empty_rectangle_copies_nothing() {
    let src = Raster::new(0, 1, Layout::Rgb8, Vec::new());
    let mut dst = Raster::new(1, 1, Layout::Rgb8, vec![7, 8, 9]);
    for (width, height) in [(0, 1), (0, 0)] {
        let rect = CopyRect {
            src_x: 0,
            src_y: 0,
            width,
            height,
        };
        assert_eq!(dst.blit(&src, rect, 0, 0), Ok(()));
    }
    let no_rows = CopyRect { height: 0, ..RIGHT };
    let wide = Raster::new(2, 1, Layout::Rgb8, vec![1, 2, 3, 4, 5, 6]);
    assert_eq!(dst.blit(&wide, no_rows, 0, 0), Ok(()));
    assert_eq!(dst.data(), [7, 8, 9]);
}

#[test]
fn blit_refuses_a_raster_with_missing_rows() {
    let mut whole = Raster::new(2, 1, Layout::Gray8, vec![1, 2]);
    let mut missing = Raster::new(2, 1, Layout::Gray8, vec![1]);
    let refusal = Err(RasterError(
        "raster holds fewer rows than it declares".to_owned(),
    ));
    assert_eq!(whole.blit(&missing, RIGHT, 0, 0), refusal);
    assert_eq!(missing.blit(&whole, RIGHT, 0, 0), refusal);
}

#[test]
fn buffer_len_counts_every_sample_or_refuses() {
    assert_eq!(Layout::Rgb8.buffer_len(5, 7), Ok(105));
    assert_eq!(
        Layout::Rgba8.buffer_len(u32::MAX, u32::MAX),
        Err(RasterError("allocation size overflow".to_owned()))
    );
}

#[test]
fn quarter_turn_keeps_each_pixel_whole_in_every_layout() {
    // Two columns, three rows; pixel `n` is `n` repeated, then its channel.
    for layout in [Layout::Gray8, Layout::GrayA8, Layout::Rgb8, Layout::Rgba8] {
        let pixels = |order: [u8; 6]| -> Vec<u8> {
            order
                .into_iter()
                .flat_map(|pixel| {
                    (0_u8..)
                        .take(layout.channels())
                        .map(move |channel| (pixel << 4_i32) | channel)
                })
                .collect()
        };
        let source = Raster::new(2, 3, layout, pixels([0, 1, 2, 3, 4, 5]));
        let turned = Raster::new(3, 2, layout, pixels([4, 2, 0, 5, 3, 1]));
        assert_eq!(source.rotate_quarters(1), turned);
    }
}

#[test]
fn quarter_turn_ignores_samples_past_the_declared_rows() {
    let source = Raster::new(2, 2, Layout::Gray8, vec![1, 2, 3, 4, 5]);
    let turned = Raster::new(2, 2, Layout::Gray8, vec![3, 1, 4, 2]);
    assert_eq!(source.rotate_quarters(1), turned);
}

#[test]
fn bitonal_keeps_alpha() {
    let source = Raster::new(2, 1, Layout::GrayA8, vec![127, 9, 128, 200]);
    let bitonal = Raster::new(2, 1, Layout::GrayA8, vec![0, 9, 255, 200]);
    assert_eq!(source.into_bitonal(), bitonal);
}

#[test]
fn arbitrary_rotation_makes_the_inside_opaque() {
    // A 1×1 canvas is one sample at the source's only pixel. The source's
    // own alpha is dropped.
    for (layout, samples, turned_layout, turned) in [
        (Layout::Gray8, vec![9], Layout::GrayA8, vec![9, 255]),
        (Layout::GrayA8, vec![9, 4], Layout::GrayA8, vec![9, 255]),
        (
            Layout::Rgb8,
            vec![9, 8, 7],
            Layout::Rgba8,
            vec![9, 8, 7, 255],
        ),
        (
            Layout::Rgba8,
            vec![9, 8, 7, 4],
            Layout::Rgba8,
            vec![9, 8, 7, 255],
        ),
    ] {
        assert_eq!(
            Raster::new(1, 1, layout, samples).rotate_arbitrary(0.0),
            Ok(Raster::new(1, 1, turned_layout, turned))
        );
    }
}

#[test]
fn arbitrary_rotation_refuses_a_raster_with_missing_pixels() {
    assert_eq!(
        Raster::new(2, 2, Layout::Gray8, vec![1, 2, 3]).rotate_arbitrary(0.0),
        Err(RasterError(
            "raster holds fewer pixels than it declares".to_owned()
        ))
    );
}
