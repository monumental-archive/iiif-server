// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! A committed fixture served the way the server serves it.

use core::{error::Error, num::NonZero};
use std::{fs::File, io, path::Path};

use iiif_core::{
    codec::{DEFAULT_MAX_DECODE_PIXELS, Master, open_master},
    colour::Engine,
    encode::JpegQuality,
    eval::evaluate,
    grammar::ImageRequest,
    info::Limits,
    pipeline,
};

/// The limits every request here is evaluated under; none is zero.
pub(crate) fn limits() -> Option<Limits> {
    let edge = NonZero::new(8192)?;
    Some(Limits::new(edge, edge, NonZero::new(8192 * 8192)?))
}

/// Open a file of `tests/fixtures`.
///
/// # Errors
///
/// The file cannot be opened.
pub(crate) fn fixture(name: &str) -> io::Result<File> {
    File::open(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures")
            .join(name),
    )
}

/// The response body to the image request `path` on the fixture `name`.
///
/// # Errors
///
/// The fixture does not open, or the request does not parse, evaluate or
/// execute against it.
pub(crate) fn serve(name: &str, path: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    serve_from(
        open_master(
            fixture(name)?,
            DEFAULT_MAX_DECODE_PIXELS,
            &Engine::default(),
        )?
        .as_mut(),
        path,
    )
}

/// The response body to the image request `path` on an opened master.
///
/// # Errors
///
/// The request does not parse, evaluate or execute against it.
pub(crate) fn serve_from(master: &mut dyn Master, path: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    let (width, height) = master.dimensions();
    let within = limits().ok_or("a limit is zero")?;
    let plan = evaluate(
        &ImageRequest::parse(path)?,
        width,
        height,
        master.layout(),
        within,
    )?;
    Ok(pipeline::execute(master, &plan, JpegQuality::DEFAULT)?)
}
