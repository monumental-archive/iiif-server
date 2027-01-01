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

#[test]
fn the_command_keeps_the_profile() {
    let file = p3_in_jpeg_xl(16, &["--lossless"]);
    let mut master = opened(file.clone());
    let pixels = whole(&mut master);
    remedied("Display P3", &file, &master.remedy, &Held::Whole(&pixels));
}
