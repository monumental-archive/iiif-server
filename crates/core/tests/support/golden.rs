// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Committed masters and the golden decodes they are compared with.

use core::{error::Error, str};
use std::{fs, path::PathBuf};

use num_traits::cast::ToPrimitive as _;

/// The path of a file of `tests/fixtures`.
#[must_use = "this only joins the path: the fixture is not read"]
pub(crate) fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

/// Read a golden file, a binary PPM: its magic number, width, height and
/// maximum sample value as written, and its samples.
///
/// # Errors
///
/// The file cannot be read, or ends inside its header.
pub(crate) fn read_ppm(name: &str) -> Result<([String; 4], Vec<u8>), Box<dyn Error>> {
    let data = fs::read(fixture_path(name))?;
    let (header, samples) = split_header(&data).ok_or("a PPM header has four fields")?;
    Ok((header.map(str::to_owned), samples.to_vec()))
}

/// A PPM's four header fields, and the samples after them.
fn split_header(data: &[u8]) -> Option<([&str; 4], &[u8])> {
    let (magic, after_magic) = split_field(data)?;
    let (width, after_width) = split_field(after_magic)?;
    let (height, after_height) = split_field(after_width)?;
    let (maximum, samples) = split_field(after_height)?;
    Some(([magic, width, height, maximum], samples))
}

/// The next header field, past any comments, and what follows the one
/// whitespace byte that ends it.
fn split_field(data: &[u8]) -> Option<(&str, &[u8])> {
    let text = data.trim_ascii_start();
    if text.starts_with(b"#") {
        let mut lines = text.splitn(2, |byte| *byte == b'\n');
        return split_field(lines.nth(1)?);
    }
    let mut parts = text.splitn(2, u8::is_ascii_whitespace);
    let field = str::from_utf8(parts.next()?).ok()?;
    Some((field, parts.next()?))
}

/// The mean and the largest absolute difference between two decodes'
/// samples; `None` when they are empty.
#[must_use = "only the lengths are asserted here: a difference by itself fails no test"]
pub(crate) fn difference(ours: &[u8], golden: &[u8]) -> Option<(f64, u8)> {
    assert_eq!(ours.len(), golden.len(), "sample count mismatch");
    let deltas = ours
        .iter()
        .zip(golden)
        .map(|(sample, wanted)| sample.abs_diff(*wanted));
    let sum: u64 = deltas.clone().map(u64::from).sum();
    Some((sum.to_f64()? / ours.len().to_f64()?, deltas.max()?))
}
