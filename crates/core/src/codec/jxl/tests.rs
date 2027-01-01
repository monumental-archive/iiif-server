// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! What makes a pyramid of a JPEG XL, and the depth that its samples are
//! converted at, by what is private to one. What it is served as is tested beside
//! the other kinds.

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
    let mut deep = [0, 1, 0xFFFE, u16::MAX, 7, 2, 0, 0, 0, 9];
    to_inks(&mut deep, 5);
    let full = u16::MAX;
    assert_eq!(deep, [full, 0xFFFE, 1, 0, 7, 0xFFFD, full, full, full, 9]);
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

/// A JPEG with a profile, repacked: coded by transform, of 8 bits.
const REPACKED: &[u8] =
    include_bytes!("../../../../../vendor/jxl-conformance/testcases/grayscale_jpeg/input.jxl");

/// What `file`, of a `model` and 8 bits, is to be served as where its samples
/// are converted at `depth`.
fn converted_at(file: &[u8], model: Model, depth: Depth) -> Vec<u8> {
    let stored = stored_samples(file, None).expect("the samples are read");
    let parts = stored.samples.iter().map(|part| part.clamp(0.0, 1.0));
    let samples = if depth == Depth::Eight {
        let levels = parts.map(|part| (part * 255.0).round().to_u8());
        Samples::Eight(levels.collect::<Option<_>>().expect("each is a level"))
    } else {
        let levels = parts.map(|part| (part * 65_535.0).round().to_u16());
        Samples::Sixteen(levels.collect::<Option<_>>().expect("each is a level"))
    };
    let profile = stored.profile.expect("it holds a profile");
    Engine::default()
        .conversion([Statement::Profile(profile.into())], model, depth)
        .to_srgb(samples)
        .expect("they are whole pixels")
}

#[test]
fn a_jpeg_xl_coded_by_transform_is_converted_at_16_bits() {
    let made = whole(&mut opened(REPACKED.to_vec()));
    let of = |depth| converted_at(REPACKED, Model::Gray, depth);
    assert_eq!(made.data(), of(Depth::SixteenOfEight));
    assert_ne!(made.data(), of(Depth::Eight));
}

/// Its samples are whole numbers of 8 bits, as those of a PNG are, and are
/// converted as they are.
#[test]
fn a_jpeg_xl_coded_without_transform_is_served_as_before() {
    let file = p3_in_jpeg_xl(8, &["--lossless"]);
    let made = whole(&mut opened(file.clone()));
    let of = |depth| converted_at(&file, Model::Rgb, depth);
    assert_eq!(made.data(), of(Depth::Eight));
    assert_ne!(made.data(), of(Depth::SixteenOfEight));
}

/// Two frames, the first coded without transform and the second cut off it for
/// one that is all by default, by transform too, and whose parts are empty.
/// libvips puts a file with nothing to keep in no boxes, so a place in the
/// codestream is one in the file.
fn followed_by_a_transform() -> Vec<u8> {
    let mut file = made_by(&[
        Step::program("vips", &["join", "in.png", "in.png", "both.v", "vertical"]),
        saving(
            &[
                &JXLSAVE[..],
                &["--lossless", "--page-height", "384", "--keep", "none"],
            ]
            .concat(),
            "both.v",
            "out.jxl",
        ),
    ]);
    let image = read(&file, DEFAULT_MAX_DECODE_PIXELS).expect("it is read");
    let second = image.frame_offset(1).expect("it has two frames");
    file.truncate(second);
    file.extend([1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    file
}

/// By every frame up to the first that is shown, which is the picture served.
#[rstest]
#[case::by_transform(REPACKED.to_vec(), &[Encoding::VarDct], true)]
#[case::in_its_last_part(
    include_bytes!("../../../../../vendor/jxl-conformance/testcases/patches/input.jxl").to_vec(),
    &[Encoding::Modular, Encoding::VarDct],
    true
)]
#[case::in_no_part(
    include_bytes!(
        "../../../../../vendor/jxl-conformance/testcases/patches_lossless/input.jxl"
    ).to_vec(),
    &[Encoding::Modular, Encoding::Modular],
    false
)]
#[case::in_a_later_picture(
    followed_by_a_transform(),
    &[Encoding::Modular, Encoding::VarDct],
    false
)]
fn a_picture_is_coded_by_transform_where_a_frame_of_it_is(
    #[case] file: Vec<u8>,
    #[case] frames: &[Encoding],
    #[case] is_so: bool,
) {
    let image = read(&file, DEFAULT_MAX_DECODE_PIXELS).expect("it is read");
    let coded = (0..).map_while(|at| image.frame(at));
    let codings: Vec<_> = coded.map(|frame| frame.header().encoding).collect();
    assert_eq!(codings, frames);
    assert_eq!(is_by_transform(&image), is_so);
}
