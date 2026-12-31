// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The raster types: what their constructors refuse, and each transform on
//! rasters small enough to write out.
//!
//! In the crate because [`CopyRect`] cannot be built, nor a buffer size
//! asked for, outside it.

use super::*;

/// The right-hand pixel of a 2×1 raster.
const RIGHT: CopyRect = CopyRect {
    src_x: 1,
    src_y: 0,
    width: 1,
    height: 1,
};

/// A whole raster, written out.
#[track_caller]
fn raster(width: u32, height: u32, layout: Layout, data: Vec<u8>) -> Raster {
    Raster::new(width, height, layout, data).expect("the samples fill the raster")
}

/// A whole raster with alpha, written out.
#[track_caller]
fn alpha_raster(width: u32, height: u32, layout: Layout, data: Vec<u8>) -> AlphaRaster {
    AlphaRaster::new(width, height, layout, data).expect("the samples fill the raster")
}

#[test]
fn blit_copies_between_rasters_of_one_layout() {
    let src = raster(2, 1, Layout::Rgb8, vec![1, 2, 3, 4, 5, 6]);
    let mut dst = raster(2, 1, Layout::Rgb8, vec![0; 6]);
    assert_eq!(dst.blit(&src, RIGHT, 0, 0), Ok(()));
    assert_eq!(dst.data(), [4, 5, 6, 0, 0, 0]);
}

#[test]
fn blit_refuses_another_layout() {
    let src = raster(2, 1, Layout::Rgb8, vec![1, 2, 3, 4, 5, 6]);
    let mut dst = raster(2, 1, Layout::Gray8, vec![7, 8]);
    assert_eq!(
        dst.blit(&src, RIGHT, 0, 0),
        Err(RasterError(
            "blit between different pixel layouts".to_owned()
        ))
    );
    assert_eq!(dst.data(), [7, 8]);
}

#[test]
fn blit_refuses_a_rectangle_past_any_edge() {
    let src = raster(2, 2, Layout::Gray8, vec![1, 2, 3, 4]);
    let whole = CopyRect {
        src_x: 0,
        src_y: 0,
        width: 2,
        height: 2,
    };
    // Each row is past one edge of one raster, the last by overflow.
    for (rect, dst_x, dst_y) in [
        (CopyRect { src_x: 1, ..whole }, 0, 0),
        (CopyRect { src_y: 1, ..whole }, 0, 0),
        (whole, 2, 0),
        (whole, 0, 2),
        (whole, u32::MAX, 0),
    ] {
        let mut dst = raster(3, 3, Layout::Gray8, vec![0; 9]);
        assert_eq!(
            dst.blit(&src, rect, dst_x, dst_y),
            Err(RasterError("blit rectangle out of bounds".to_owned())),
            "{rect:?} at {dst_x}, {dst_y}"
        );
        assert_eq!(dst.data(), [0; 9]);
    }
}

#[test]
fn blit_fills_up_to_the_far_corner() {
    let src = raster(2, 2, Layout::Gray8, vec![1, 2, 3, 4]);
    let mut dst = raster(3, 3, Layout::Gray8, vec![0; 9]);
    let whole = CopyRect {
        src_x: 0,
        src_y: 0,
        width: 2,
        height: 2,
    };
    assert_eq!(dst.blit(&src, whole, 1, 1), Ok(()));
    assert_eq!(dst.data(), [0, 0, 0, 0, 1, 2, 0, 3, 4]);
}

#[test]
fn blit_of_an_empty_rectangle_copies_nothing() {
    let src = raster(0, 1, Layout::Rgb8, Vec::new());
    let mut dst = raster(1, 1, Layout::Rgb8, vec![7, 8, 9]);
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
    let wide = raster(2, 1, Layout::Rgb8, vec![1, 2, 3, 4, 5, 6]);
    assert_eq!(dst.blit(&wide, no_rows, 0, 0), Ok(()));
    assert_eq!(dst.data(), [7, 8, 9]);
}

#[test]
fn raster_error_names_itself_and_its_cause() {
    assert_eq!(
        RasterError("allocation size overflow".to_owned()).to_string(),
        "raster error: allocation size overflow"
    );
}

#[test]
fn pixel_count_holds_the_largest_image() {
    assert_eq!(pixel_count(3, 5), 15);
    assert_eq!(pixel_count(u32::MAX, u32::MAX), 0xFFFF_FFFE_0000_0001);
}

#[test]
fn buffer_len_counts_every_sample_or_refuses() {
    assert_eq!(Layout::Rgb8.buffer_len(5, 7), Ok(105));
    assert_eq!(
        Layout::Rgb8.buffer_len(u32::MAX, u32::MAX),
        Err(RasterError("allocation size overflow".to_owned()))
    );
}

#[test]
fn a_buffer_of_the_wrong_length_is_refused() {
    let refusal = |expected: usize, samples: usize| {
        RasterError(format!("2×1 pixels are {expected} samples, not {samples}"))
    };
    // A row one sample short, and a row one sample long.
    for (layout, whole, wrong) in [(Layout::Gray8, 2, [1, 3]), (Layout::Rgb8, 6, [5, 7])] {
        for samples in wrong {
            assert_eq!(
                Raster::new(2, 1, layout, vec![0; samples]),
                Err(refusal(whole, samples))
            );
        }
    }
    for (layout, whole, wrong) in [(Layout::Gray8, 4, [3, 5]), (Layout::Rgb8, 8, [7, 9])] {
        for samples in wrong {
            assert_eq!(
                AlphaRaster::new(2, 1, layout, vec![0; samples]),
                Err(refusal(whole, samples))
            );
        }
    }
}

#[test]
fn mirror_reverses_each_row_and_keeps_each_pixel_whole() {
    let gray = raster(2, 2, Layout::Gray8, vec![1, 2, 3, 4]);
    assert_eq!(gray.mirror(), raster(2, 2, Layout::Gray8, vec![2, 1, 4, 3]));
    let rgb = raster(2, 1, Layout::Rgb8, vec![1, 2, 3, 4, 5, 6]);
    assert_eq!(
        rgb.mirror(),
        raster(2, 1, Layout::Rgb8, vec![4, 5, 6, 1, 2, 3])
    );
    let no_columns = raster(0, 2, Layout::Rgb8, Vec::new());
    assert_eq!(no_columns.clone().mirror(), no_columns);
}

#[test]
fn quarter_turn_keeps_each_pixel_whole_in_every_layout() {
    // Two columns, three rows; pixel `n` is `n` repeated, then its channel.
    for layout in [Layout::Gray8, Layout::Rgb8] {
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
        let source = raster(2, 3, layout, pixels([0, 1, 2, 3, 4, 5]));
        let turned = raster(3, 2, layout, pixels([4, 2, 0, 5, 3, 1]));
        assert_eq!(source.rotate_quarters(1), turned);
    }
}

#[test]
fn gray_uses_libjpegs_weights() {
    // White, black, each primary alone, a mix, then two colours whose luma
    // by the three-digit weights is on the other side of a half: 28.5 and
    // 172.499 by those, 28.4996 and 172.5005 by libjpeg's.
    let colours = [
        ([255, 255, 255], 255),
        ([0, 0, 0], 0),
        ([255, 0, 0], 76),
        ([0, 255, 0], 150),
        ([0, 0, 255], 29),
        ([200, 100, 50], 124),
        ([0, 0, 250], 28),
        ([25, 252, 150], 173),
    ];
    for (colour, luma) in colours {
        assert_eq!(
            raster(1, 1, Layout::Rgb8, colour.to_vec()).into_gray(),
            raster(1, 1, Layout::Gray8, vec![luma]),
            "{colour:?}"
        );
    }
}

#[test]
fn gray_keeps_alpha() {
    assert_eq!(
        alpha_raster(1, 1, Layout::Rgb8, vec![255, 0, 0, 9]).into_gray(),
        alpha_raster(1, 1, Layout::Gray8, vec![76, 9])
    );
}

#[test]
fn bitonal_keeps_alpha() {
    let source = alpha_raster(2, 1, Layout::Gray8, vec![127, 9, 128, 200]);
    let bitonal = alpha_raster(2, 1, Layout::Gray8, vec![0, 9, 255, 200]);
    assert_eq!(source.into_bitonal(), bitonal);
}

/// A colour as it is, and the same one multiplied by its alpha: the third is
/// 200 at an alpha of 100, 78.4 of 255, which over white is 233.4.
#[test]
fn a_picture_is_laid_over_white_whether_its_alpha_is_in_its_colours_or_not() {
    let plain = [10, 255, 90, 0, 200, 100, 255, 100];
    let multiplied = [10, 255, 0, 0, 78, 100, 100, 100];
    let white = raster(4, 1, Layout::Gray8, vec![10, 255, 233, 255]);
    let of = |samples: [u8; 8]| alpha_raster(4, 1, Layout::Gray8, samples.to_vec());
    assert_eq!(of(plain).flatten_over_white(), white);
    assert_eq!(of(multiplied).flatten_multiplied_over_white(), white);

    let colours = alpha_raster(1, 1, Layout::Rgb8, vec![78, 0, 100, 100]);
    assert_eq!(
        colours.flatten_multiplied_over_white(),
        raster(1, 1, Layout::Rgb8, vec![233, 155, 255])
    );
}

#[test]
fn a_colour_that_is_more_than_its_alpha_is_white() {
    let picture = alpha_raster(1, 1, Layout::Gray8, vec![200, 100]);
    assert_eq!(picture.flatten_multiplied_over_white().data(), [255]);
}

#[test]
fn bitonal_is_the_gray_at_its_threshold() {
    // Luma 29 and 150.
    let source = raster(2, 1, Layout::Rgb8, vec![0, 0, 255, 0, 255, 0]);
    assert_eq!(
        source.into_bitonal(),
        raster(2, 1, Layout::Gray8, vec![0, 255])
    );
}

#[test]
fn arbitrary_rotation_makes_the_inside_opaque() {
    // A 1×1 canvas is one sample at the source's only pixel.
    for (layout, samples, turned) in [
        (Layout::Gray8, vec![9], vec![9, 255]),
        (Layout::Rgb8, vec![9, 8, 7], vec![9, 8, 7, 255]),
    ] {
        assert_eq!(
            raster(1, 1, layout, samples).rotate_arbitrary(0.0),
            Ok(alpha_raster(1, 1, layout, turned))
        );
    }
}

#[test]
fn arbitrary_rotation_of_no_pixels_is_transparent() {
    // The canvas is never smaller than a pixel.
    assert_eq!(
        raster(0, 0, Layout::Gray8, Vec::new()).rotate_arbitrary(0.0),
        Ok(alpha_raster(1, 1, Layout::Gray8, vec![0, 0]))
    );
}

#[test]
fn arbitrary_rotation_refuses_a_canvas_too_large_to_allocate() {
    // No columns, so no samples, but at 45° its height spans both sides of
    // the canvas.
    assert_eq!(
        raster(0, u32::MAX, Layout::Rgb8, Vec::new()).rotate_arbitrary(45.0),
        Err(RasterError("allocation size overflow".to_owned()))
    );
}

#[test]
fn arbitrary_rotation_covers_a_sample_on_the_frames_edge() {
    // The sine of a whole turn is a hair below zero, not zero, so the
    // canvas is a pixel larger than a line across it. The samples on the
    // line's middle are then exactly on its two long edges, and those on
    // either side of the middle fall inside one edge and outside the other.
    let line = vec![10, 20, 30, 40, 50];
    let outside = [0, 0];
    let [first, second, middle, fourth, fifth] =
        [[10, 255], [20, 255], [30, 255], [40, 255], [50, 255]];

    let lying = raster(5, 1, Layout::Gray8, line.clone());
    let lying_turned = [
        [outside, outside, middle, fourth, fifth],
        [first, second, middle, outside, outside],
    ];
    assert_eq!(
        lying.rotate_arbitrary(360.0),
        Ok(alpha_raster(
            5,
            2,
            Layout::Gray8,
            lying_turned.concat().concat()
        ))
    );

    let standing = raster(1, 5, Layout::Gray8, line);
    let standing_turned = [
        [first, outside],
        [second, outside],
        [middle, middle],
        [outside, fourth],
        [outside, fifth],
    ];
    assert_eq!(
        standing.rotate_arbitrary(360.0),
        Ok(alpha_raster(
            2,
            5,
            Layout::Gray8,
            standing_turned.concat().concat()
        ))
    );
}

#[test]
fn a_sample_between_four_is_blended_in_whole_numbers() {
    // A 3×3 source turned by 10° has a 4×4 canvas. The canvas pixel right of
    // and below its centre falls 37960/65536 of the way across and
    // 26580/65536 of the way down between the source's last four pixels.
    // The last two rows blend to 143.4994 and 49.4999, just short of the
    // half that would round them up.
    for (corners, blended) in [
        ([255, 255, 255, 255], 255),
        ([0, 255, 0, 255], 148),
        ([0, 0, 255, 255], 103),
        ([0, 250, 130, 150], 143),
        ([0, 70, 80, 50], 49),
    ] {
        let [top_left, top_right, bottom_left, bottom_right] = corners;
        let source = [
            [0, 0, 0],
            [0, top_left, top_right],
            [0, bottom_left, bottom_right],
        ];
        let turned = raster(3, 3, Layout::Gray8, source.concat())
            .rotate_arbitrary(10.0)
            .expect("the canvas is small");
        assert_eq!((turned.width(), turned.height()), (4, 4));
        assert_eq!(
            turned.data().as_chunks::<2>().0.get(2 * 4 + 2),
            Some(&[blended, 255]),
            "{corners:?}"
        );
    }
}
