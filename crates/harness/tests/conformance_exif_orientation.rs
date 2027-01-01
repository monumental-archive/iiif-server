// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The examples of every EXIF orientation that other software is tested with,
//! which are committed under `vendor/exif-orientation/`.
//!
//! They are a landscape and a portrait photograph, each saved without an
//! orientation, whose file ends in `_0`, and with each of the eight. Each file is
//! judged twice. The vote's references judge its components, as they are stored,
//! and the picture that is served, as it is viewed. And the file of orientation 1,
//! which nothing turns, judges the turn of the seven after it, with no other
//! decoder.

extern crate alloc;

use alloc::collections::BTreeMap;
use core::{cell::RefCell, num::NonZero};
use std::{
    fs::File,
    io::{self, Write as _},
    path::Path,
};

use iiif_core::{
    codec::{DEFAULT_MAX_DECODE_PIXELS, open_master},
    colour::Engine,
    image::{Layout, Raster},
    info::{Info, Limits},
};
use iiif_harness::{
    audit::report,
    output, repository,
    suite::{Call, Served, check},
    vote::{Stop, served_apart},
};

/// What the set says of its file `name`: every picture of it is sound.
fn call(name: &str) -> Option<Call> {
    (Path::new(name).extension()? == "jpg").then_some(Call::Sound)
}

/// How a file differs from what the vote's references make of it, or its
/// info.json from the picture that is served.
fn judge(served: Served<'_>) -> Result<Option<String>, Stop> {
    let file = File::open(served.path).map_err(|err| Stop::Broken(err.to_string()))?;
    let master = open_master(file, DEFAULT_MAX_DECODE_PIXELS, &Engine::default())
        .map_err(|err| Stop::Broken(err.to_string()))?;
    let limits = Limits::new(
        NonZero::<u32>::MAX,
        NonZero::<u32>::MAX,
        NonZero::<u64>::MAX,
    );
    let info = Info::new(String::new(), &master.describe(), limits);
    let (said, viewed) = ((info.width, info.height), size(served.picture));
    if said != viewed {
        return Ok(Some(format!(
            "info.json says {said:?}, and the picture is {viewed:?}"
        )));
    }
    served_apart(&output, served.path, served.bytes, served.picture)
}

/// The width and the height of `picture`.
const fn size(picture: &Raster) -> (u32, u32) {
    (picture.width(), picture.height())
}

/// How far apart two pictures of one size are: the sum of the differences of
/// their samples, which orders pictures of that size as the mean does.
fn distance(picture: &Raster, other: &Raster) -> u64 {
    picture
        .data()
        .iter()
        .zip(other.data())
        .map(|(sample, against)| u64::from(sample.abs_diff(*against)))
        .sum()
}

/// How `picture` is not turned as `upright` is, another picture of the same
/// scene: it is of another size, or no nearer to it than after a turn or a
/// mirroring that keeps its size.
fn misturned(picture: &Raster, upright: &Raster) -> Option<String> {
    if size(picture) != size(upright) {
        return Some(format!(
            "it is {:?}, and orientation 1 is {:?}",
            size(picture),
            size(upright)
        ));
    }
    let half_turned = picture.clone().rotate_quarters(2);
    let (change, nearest) = [
        ("turned by 180\u{b0}", half_turned.clone()),
        ("mirrored left to right", picture.clone().mirror()),
        ("mirrored top to bottom", half_turned.mirror()),
    ]
    .map(|(change, other)| (change, distance(&other, upright)))
    .into_iter()
    .min_by_key(|(_, apart)| *apart)?;
    (nearest <= distance(picture, upright))
        .then(|| format!("it is no nearer to orientation 1 than {change}"))
}

#[test]
fn every_orientation_is_served_as_viewed() {
    let kept = RefCell::new(BTreeMap::new());
    let keep = |served: Served<'_>| {
        let name = served.path.file_stem().unwrap_or_default();
        kept.borrow_mut()
            .insert(name.to_string_lossy().into_owned(), served.picture.clone());
        judge(served)
    };
    // No file is refused, so the list of those that may be is empty.
    let found = check(&repository("vendor/exif-orientation"), call, keep, &[]);
    let (mut said, mut faults) = (Vec::new(), Vec::new());
    let passed = report(found, &mut said, &mut faults, None).expect("the report is written");
    io::stdout().write_all(&said).expect("the log takes it");
    assert!(passed, "{}", String::from_utf8_lossy(&faults));
    assert_eq!(
        String::from_utf8_lossy(&said),
        "LICENSE: passed over: it is no picture of the suite\n\
         PINNED.toml: passed over: it is no picture of the suite\n\
         18 sound served as judged, 0 broken refused, 0 sound refused as expected, 0 faults\n"
    );

    let pictures = kept.into_inner();
    for photograph in ["Landscape", "Portrait"] {
        let of = |orientation: u8| {
            pictures
                .get(&format!("{photograph}_{orientation}"))
                .expect("the set has each orientation of each photograph")
        };
        for orientation in 2..=8 {
            assert_eq!(
                misturned(of(orientation), of(1)),
                None,
                "{photograph}_{orientation}"
            );
        }
    }
}

#[test]
fn a_picture_that_is_turned_another_way_is_told_from_one_that_is_not() {
    let gray = |width, height, samples: [u8; 6]| {
        Raster::new(width, height, Layout::Gray8, samples.to_vec()).expect("six samples")
    };
    let upright = gray(3, 2, [10, 20, 30, 40, 50, 60]);
    for (picture, expected) in [
        // The same scene with losses of its own.
        (gray(3, 2, [11, 19, 30, 40, 52, 60]), None),
        // Each of the three changes undoes itself.
        (
            gray(3, 2, [60, 50, 40, 30, 20, 10]),
            Some("it is no nearer to orientation 1 than turned by 180\u{b0}"),
        ),
        (
            gray(3, 2, [30, 20, 10, 60, 50, 40]),
            Some("it is no nearer to orientation 1 than mirrored left to right"),
        ),
        (
            gray(3, 2, [40, 50, 60, 10, 20, 30]),
            Some("it is no nearer to orientation 1 than mirrored top to bottom"),
        ),
        // One that every change leaves as it was says nothing of its turn.
        (
            gray(3, 2, [7; 6]),
            Some("it is no nearer to orientation 1 than turned by 180\u{b0}"),
        ),
        (
            gray(2, 3, [10, 20, 30, 40, 50, 60]),
            Some("it is (2, 3), and orientation 1 is (3, 2)"),
        ),
    ] {
        assert_eq!(misturned(&picture, &upright).as_deref(), expected);
    }
}
