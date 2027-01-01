// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What makes a pyramid of a JPEG XL, by what is private to one. What it is
//! served as is tested beside the other kinds.

use rstest::rstest;

use super::*;
use crate::codec::{
    DEFAULT_MAX_DECODE_PIXELS, Step,
    tests::{
        Held, JXLSAVE, advice_of, nonzero, of_multiplied_colours, p3_in_jpeg_xl, remedied, run,
        saving, whole,
    },
};

/// The committed picture as a JPEG XL that these `steps` make of it.
fn made_by(steps: &[Step]) -> Vec<u8> {
    let picture = include_bytes!("../../../../../tests/fixtures/rgb_plain.png");
    run(("in.png", picture), steps, "out.jxl").expect("libvips saves the image")
}

/// The master in `file`, under the default ceiling.
fn opened(file: Vec<u8>) -> JxlMaster {
    JxlMaster::new(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default()).expect("the master opens")
}

/// No test shows that a copy of any of these holds the same pixels.
#[rstest]
#[case::multiplied(of_multiplied_colours())]
#[case::inks(include_bytes!(
    "../../../../../vendor/jxl-conformance/testcases/cmyk_layers/input.jxl"
).to_vec())]
#[case::lossy(made_by(&[saving(&JXLSAVE, "in.png", "out.jxl")]))]
#[case::linear(made_by(&[
    Step::program("vips", &["colourspace", "in.png", "in.v", "scrgb"]),
    saving(&[&JXLSAVE[..], &["--lossless"]].concat(), "in.v", "out.jxl"),
]))]
#[case::profile_and_alpha(made_by(&[
    Step::program("vips", &["icc_import", "in.png", "lab.v", "--input-profile", "srgb"]),
    Step::program(
        "vips",
        &["icc_export", "lab.v", "p3.v", "--output-profile", "p3", "--depth", "8"],
    ),
    Step::program("vips", &["bandjoin_const", "p3.v", "in.v", "100"]),
    saving(&[&JXLSAVE[..], &["--lossless"]].concat(), "in.v", "out.jxl"),
]))]
fn a_large_one_of_another_kind_is_told_in_words(#[case] small: Vec<u8>) {
    let mut master = opened(small);
    master.ladder = Ladder::new((nonzero(2001), nonzero(2000)));
    let told = Remedy::words("make a pyramid from its source");
    assert_eq!(advice_of(&master).remedy, told);
}

/// The alpha after the four inks is as it was, at either depth.
#[test]
fn the_light_that_inks_leave_is_turned_into_the_inks() {
    let mut deep = [0, 1, 65_534, u16::MAX, 7, 2, 0, 0, 0, 9];
    to_inks(&mut deep, 5);
    let full = u16::MAX;
    assert_eq!(deep, [full, 65_534, 1, 0, 7, 65_533, full, full, full, 9]);
    let mut without_alpha = [0, 1, 254, u8::MAX, 7, 2, 0, 0];
    to_inks(&mut without_alpha, 4);
    assert_eq!(without_alpha, [u8::MAX, 254, 1, 0, 248, 253, 255, 255]);
}

#[test]
fn the_command_keeps_the_profile() {
    let file = p3_in_jpeg_xl(16, &["--lossless"]);
    let mut master = opened(file.clone());
    let pixels = whole(&mut master);
    remedied("Display P3", &file, &master.remedy, &Held::Whole(&pixels));
}
