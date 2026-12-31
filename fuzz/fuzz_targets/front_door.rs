// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The front door: a hostile request gets an answer, never a panic and never
//! a server error.
//!
//! The input is a request as text: a line of method and path, then a line for
//! each header. It goes to the function the listener calls. Every master
//! behind it is sound, so no request has a reason for a status of 500 or
//! more.
#![no_main]

extern crate alloc;

use alloc::sync::Arc;
use core::{num::NonZero, str::from_utf8, time::Duration};
use std::{env, fs, process, sync::LazyLock};

use hyper::Request;
use iiif_core::{
    codec::DEFAULT_MAX_DECODE_PIXELS, colour::Engine, encode::JpegQuality, info::Limits,
};
use iiif_server::{
    app::{App, Roots, SourceRoot},
    metrics::Metrics,
    pool::Pool,
};
use iiif_sources::LocalRoot;
use libfuzzer_sys::fuzz_target;
use tokio::{runtime::Runtime, sync::Semaphore};

/// The harness's own choice: a sound master of each kind, by the identifier it
/// is served under.
const MASTERS: [(&str, &[u8]); 11] = [
    (
        "rgb_pyramid.tif",
        include_bytes!("../../tests/fixtures/rgb_pyramid.tif"),
    ),
    (
        "two_pages.tif",
        include_bytes!("../../tests/fixtures/two_pages.tif"),
    ),
    (
        "layout_gray16.tif",
        include_bytes!("../../tests/fixtures/layout_gray16.tif"),
    ),
    (
        "jpeg_tiff_ycbcr420.tif",
        include_bytes!("../../tests/fixtures/jpeg_tiff_ycbcr420.tif"),
    ),
    (
        "rgb_plain.png",
        include_bytes!("../../tests/fixtures/rgb_plain.png"),
    ),
    (
        "layout_gray_alpha.png",
        include_bytes!("../../tests/fixtures/layout_gray_alpha.png"),
    ),
    (
        "layout_palette.png",
        include_bytes!("../../tests/fixtures/layout_palette.png"),
    ),
    (
        "rgb_plain.jpg",
        include_bytes!("../../tests/fixtures/rgb_plain.jpg"),
    ),
    (
        "lossless_rgb.jpg",
        include_bytes!("../../tests/fixtures/lossless_rgb.jpg"),
    ),
    (
        "rgb_pyramid.jp2",
        include_bytes!("../../tests/fixtures/rgb_pyramid.jp2"),
    ),
    (
        "jp2_gray.jp2",
        include_bytes!("../../tests/fixtures/jp2_gray.jp2"),
    ),
];

/// The longest side of an output. The harness's own limit, so that every
/// output stays small.
const MAX_SIDE: NonZero<u32> = NonZero::<u32>::MIN.saturating_add(255);

/// The application every input asks, and the runtime it runs on.
#[expect(
    clippy::expect_used,
    reason = "a harness that cannot start has nothing to search, and says why."
)]
static SERVER: LazyLock<(Runtime, Arc<App>)> = LazyLock::new(|| {
    // Its own directory, since several of these run side by side.
    let directory = env::temp_dir().join(format!("iiif-front-door-{}", process::id()));
    fs::create_dir_all(&directory).expect("the masters' directory is made");
    for (name, bytes) in MASTERS {
        fs::write(directory.join(name), bytes).expect("a master is written");
    }
    let root = LocalRoot::new(&directory).expect("the masters' directory opens");
    let pool = Pool::new((NonZero::<usize>::MIN, "workers"), (1, "queue depth"))
        .expect("one worker and one waiting request make a pool");
    let app = App {
        roots: Roots::One(SourceRoot::Local(root)),
        limits: Limits::new(MAX_SIDE, MAX_SIDE, NonZero::<u64>::MAX),
        jpeg_quality: JpegQuality::DEFAULT,
        max_decode_pixels: DEFAULT_MAX_DECODE_PIXELS,
        cache_max_age: Duration::ZERO,
        // The base of every `id` is then read from the request's `Host`.
        public_base: None,
        admission: Arc::new(Semaphore::new(pool.admitted())),
        decode_permits: Arc::new(Semaphore::new(pool.workers())),
        pool,
        metrics: Arc::new(Metrics::default()),
        colours: Arc::new(Engine::default()),
    };
    let runtime = pool.runtime().expect("the runtime starts");
    (runtime, Arc::new(app))
});

fuzz_target!(|data: &[u8]| {
    let Ok(text) = from_utf8(data) else {
        return;
    };
    let mut lines = text.lines();
    let Some((method, path)) = lines.next().and_then(|line| line.split_once(' ')) else {
        return;
    };
    let Ok(request) = lines
        .filter_map(|line| line.split_once(": "))
        .fold(
            Request::builder().method(method).uri(path),
            |request, (name, value)| request.header(name, value),
        )
        .body(())
    else {
        return;
    };
    let (runtime, app) = &*SERVER;
    let response = runtime.block_on(Arc::clone(app).handle(request));
    assert!(
        !response.status().is_server_error(),
        "{} from {text:?}: {:?}",
        response.status(),
        response.body()
    );
});
