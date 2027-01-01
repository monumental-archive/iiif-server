// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The conformance suite of JPEG XL, ISO/IEC 18181-3, whose streams are
//! committed under `vendor/jxl-conformance/` but for four.
//!
//! Every stream is sound. Each is served, and its decode is judged before its
//! colours are converted: by what libvips reads of it, or by the standard's own
//! picture where libvips reads none. `audit:conformance-jxl` holds every stream
//! to that picture, and fetches the four.

use core::iter;
use std::{
    fs,
    io::{self, Write as _},
    path::PathBuf,
};

use iiif_core::codec::jxl::stored_samples;
use iiif_harness::{
    audit::report,
    jxl_reference::{apart, apart_from_libvips, call},
    output, repository,
    suite::{Call, Served, check},
    vote::read_by_libvips,
};

/// Where the suite's cases are.
fn suite() -> PathBuf {
    repository("vendor/jxl-conformance/testcases")
}

/// Hold the streams that `called` calls sound to what judges them, and give what
/// is said of them.
///
/// # Errors
///
/// One is not served, or is apart from its judge, or nothing can be said.
fn held<C>(called: C) -> Result<String, String>
where
    C: Fn(&str) -> Option<Call>,
{
    let references = repository("tests/fixtures/jxl-conformance");
    let judge = |served: Served<'_>| apart(&output, &suite(), &references, served);
    let found = check(&suite(), called, judge, &[]);
    let (mut said, mut faults) = (Vec::new(), Vec::new());
    let passed = report(found, &mut said, &mut faults, None).map_err(|err| err.to_string())?;
    io::stdout()
        .write_all(&said)
        .map_err(|err| err.to_string())?;
    let log = if passed { said } else { faults };
    let text = String::from_utf8(log).map_err(|err| err.to_string())?;
    if passed { Ok(text) } else { Err(text) }
}

/// The last line of a report in which so many streams were held.
fn all_of(streams: u32) -> String {
    format!(
        "{streams} sound served as judged, 0 broken refused, 0 sound refused as expected, 0 faults"
    )
}

#[test]
fn every_stream_of_the_jpeg_xl_suite_is_served() {
    let said = held(call).expect("each is as its judge has it");
    assert_eq!(said.lines().last(), Some(&*all_of(36)));
}

/// The stream is stored in the format's own colour space, and libvips reads 8
/// bits of it in linear light. One sample is moved to each side of the furthest
/// that it may be: 0.004 by the standard, and a level and a half of 255.
#[test]
fn a_stream_is_held_to_libvips_before_its_colours_are_converted() {
    let path = suite().join("grayscale/input.jxl");
    let stream = fs::read(&path).expect("it is committed");
    let ours = stored_samples(&stream, None).expect("it decodes").samples;
    let theirs = read_by_libvips(&output, &path).expect("libvips reads it");
    assert_eq!(apart_from_libvips(&ours, &theirs, 0.004), None);
    let middle = theirs
        .samples
        .iter()
        .position(|sample| (0.25..0.75).contains(sample))
        .expect("the picture has a gray");
    let wanted = theirs.samples.get(middle).expect("it was found");
    for (apart_by, is_apart) in [
        (0.0098, false),
        (-0.0098, false),
        (0.01, true),
        (-0.01, true),
    ] {
        let moved: Vec<f32> = iter::zip(0.., &ours)
            .map(|(at, sample)| {
                if at == middle {
                    wanted + apart_by
                } else {
                    *sample
                }
            })
            .collect();
        let said = apart_from_libvips(&moved, &theirs, 0.004);
        assert_eq!(said.is_some(), is_apart, "{apart_by}: {said:?}");
        if let Some(words) = said {
            assert!(
                words.starts_with(&format!("sample {middle} is ")),
                "{words}"
            );
        }
    }
    let (fewer, _) = ours.split_at(7);
    assert_eq!(
        apart_from_libvips(fewer, &theirs, 0.004),
        Some("7 samples here, 40000 vips".to_owned())
    );
}

#[test]
fn a_stream_libvips_does_not_read_is_held_to_its_reference() {
    for name in ["cmyk_layers", "spot"] {
        let stream = format!("{name}/input.jxl");
        let refused = read_by_libvips(&output, &suite().join(&stream));
        assert!(refused.is_err(), "{name}: libvips reads it");
        let said = held(|called| (called == stream).then_some(Call::Sound))
            .expect("it is within its allowance");
        assert_eq!(said.lines().last(), Some(&*all_of(1)), "{name}");
    }
}
