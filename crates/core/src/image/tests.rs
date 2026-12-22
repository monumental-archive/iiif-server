// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The layout check in [`Raster::blit`], which only this crate can call:
//! a [`CopyRect`] cannot be built outside it.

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
