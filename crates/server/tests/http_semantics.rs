// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! HTTP-layer conformance semantics, tested against the real handler with
//! the committed fixture — no sockets, exact header assertions. Where what
//! matters is the request as it is sent, it goes through hyper's own parser.

extern crate alloc;

use alloc::{collections::BTreeSet, sync::Arc};
use core::{
    convert::Infallible, error::Error, num::NonZero, ops::ControlFlow, pin::pin, str,
    time::Duration,
};
#[cfg(unix)]
use std::os::unix::net::UnixListener;
use std::{
    env::VarError,
    fs::{self, File},
    io,
    path::Path,
    process::Command,
    sync::mpsc,
    thread,
    time::UNIX_EPOCH,
};

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::{
    Request, Response, StatusCode,
    header::HeaderValue,
    http::{Error as HttpError, Result as HttpResult, request::Builder},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use iiif_core::{
    codec::{DEFAULT_MAX_DECODE_PIXELS, Master as _, simple::SimpleMaster},
    colour::Engine,
    encode::JpegQuality,
    info::Limits,
};
use iiif_harness::{link, output, repository};
use iiif_server::{
    app::{App, Roots, SourceRoot},
    cli::{self, PublicBase},
    metrics::Metrics,
    pool::Pool,
};
use iiif_sources::LocalRoot;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _, duplex},
    runtime,
    sync::Semaphore,
    time::timeout,
};

/// The type of a 3.0 info.json, with the profile parameter the
/// specification gives it.
const LD_JSON: &str = "application/ld+json;profile=\"http://iiif.io/api/image/3/context.json\"";

/// # Errors
///
/// The fixture directory is missing.
fn fixture_root() -> io::Result<SourceRoot> {
    let root = repository("tests/fixtures");
    Ok(SourceRoot::Local(LocalRoot::new(&root)?))
}

/// Limits that let an image be `width` wide; `None` where that is zero.
fn limits(width: u32) -> Option<Limits> {
    Some(Limits::new(
        NonZero::new(width)?,
        NonZero::new(8192)?,
        NonZero::new(8192 * 8192)?,
    ))
}

/// A pool the server can run with; `None` where it could not.
fn pool(workers: usize, queue_depth: usize) -> Option<Pool> {
    Pool::new(
        (NonZero::new(workers)?, "--workers"),
        (queue_depth, "--queue-depth"),
    )
    .ok()
}

/// The application [`app`] shares, for a test that changes a field first.
///
/// # Errors
///
/// The fixture directory is missing.
fn unshared_app() -> io::Result<App> {
    Ok(App {
        roots: Roots::One(fixture_root()?),
        limits: limits(8192).ok_or_else(|| io::Error::other("a limit is zero"))?,
        jpeg_quality: JpegQuality::DEFAULT,
        max_decode_pixels: DEFAULT_MAX_DECODE_PIXELS,
        cache_max_age: Duration::from_secs(3600),
        public_base: Some(
            PublicBase::new("--public-base", "https://images.example.org")
                .map_err(io::Error::other)?,
        ),
        admission: Arc::new(Semaphore::new(8)),
        decode_permits: Arc::new(Semaphore::new(4)),
        pool: pool(4, 4).ok_or_else(|| io::Error::other("no such pool"))?,
        metrics: Arc::new(Metrics::default()),
        colours: Arc::new(Engine::default()),
    })
}

/// # Errors
///
/// The fixture directory is missing.
fn app() -> io::Result<Arc<App>> {
    unshared_app().map(Arc::new)
}

/// The application of a server that was started with `flags`, as far as they
/// set its cache lifetime and its ceiling on a master decoded whole.
///
/// # Errors
///
/// The fixture directory is missing, or the flags are refused.
fn app_told(flags: &[&str]) -> io::Result<Arc<App>> {
    let args: Vec<String> = [&["serve", "masters"], flags]
        .concat()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let mut refusal = Vec::new();
    let unset = |_: &str| Err(VarError::NotPresent);
    let ControlFlow::Continue(config) = cli::run(&args, unset, |_| false, io::sink(), &mut refusal)
    else {
        return Err(io::Error::other(
            String::from_utf8_lossy(&refusal).into_owned(),
        ));
    };
    Ok(Arc::new(App {
        cache_max_age: config.cache_max_age,
        max_decode_pixels: config.max_decode_pixels,
        ..unshared_app()?
    }))
}

/// Answer a request that has no body. As one of HTTP/1.1 it needs a `Host`,
/// which is `127.0.0.1:6363` unless it is given one.
///
/// # Errors
///
/// The builder holds a malformed part.
async fn send(app: &Arc<App>, request: Builder) -> HttpResult<Response<Full<Bytes>>> {
    let mut bodiless = request.body(())?;
    bodiless
        .headers_mut()
        .entry("host")
        .or_insert(HeaderValue::from_static("127.0.0.1:6363"));
    Ok(Arc::clone(app).handle(bodiless).await)
}

/// Answer a `GET` of `path`.
///
/// # Errors
///
/// The path is not a URI.
async fn get(app: &Arc<App>, path: &str) -> HttpResult<Response<Full<Bytes>>> {
    send(app, Request::get(path)).await
}

/// A header's value, where the response has it as text.
fn header<'response>(
    response: &'response Response<Full<Bytes>>,
    name: &str,
) -> Option<&'response str> {
    response.headers().get(name)?.to_str().ok()
}

async fn body_of(response: Response<Full<Bytes>>) -> Bytes {
    let Ok(body) = response.into_body().collect().await;
    body.to_bytes()
}

#[tokio::test]
async fn base_uri_redirects_to_info() {
    let app = app().expect("the fixture root opens");
    let response = get(&app, "/iiif/3/rgb_pyramid.tif")
        .await
        .expect("a valid request");
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        header(&response, "location"),
        Some("https://images.example.org/iiif/3/rgb_pyramid.tif/info.json")
    );
    assert_eq!(header(&response, "access-control-allow-origin"), Some("*"));
}

#[tokio::test]
async fn info_json_semantics() {
    let app = app().expect("the fixture root opens");
    let response = get(&app, "/iiif/3/rgb_pyramid.tif/info.json")
        .await
        .expect("a valid request");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "content-type"), Some(LD_JSON));
    assert_eq!(header(&response, "vary"), Some("Accept"));
    assert!(
        header(&response, "link")
            .expect("a link header")
            .contains("level2.json>;rel=\"profile\"")
    );

    // Asking for plain JSON flips the media type, on whichever line of
    // the header it is asked for.
    let negotiated = send(
        &app,
        Request::get("/iiif/3/rgb_pyramid.tif/info.json")
            .header("accept", "text/html")
            .header("accept", "application/json"),
    )
    .await
    .expect("a valid request");
    assert_eq!(
        header(&negotiated, "content-type"),
        Some("application/json")
    );
}

#[tokio::test]
async fn each_listed_size_of_a_picture_one_pixel_high_is_served() {
    let app = app().expect("the fixture root opens");
    let response = get(&app, "/iiif/3/thin_gdal_pyramid.tif/info.json")
        .await
        .expect("a valid request");
    assert_eq!(response.status(), StatusCode::OK);
    let info: Value =
        serde_json::from_slice(&body_of(response).await).expect("the document is JSON");
    let sizes = [750_u32, 1500, 3000].map(|width| json!({ "width": width, "height": 1_u32 }));
    assert_eq!(info.get("sizes"), Some(&json!(sizes)));
    for size in ["1500,1", "750,1"] {
        let path = format!("/iiif/3/thin_gdal_pyramid.tif/full/{size}/0/default.png");
        let image = get(&app, &path).await.expect("a valid request");
        assert_eq!(image.status(), StatusCode::OK, "{size}");
    }
}

#[tokio::test]
async fn info_json_uses_public_base() {
    let app = app().expect("the fixture root opens");
    let response = get(&app, "/iiif/3/rgb_pyramid.tif/info.json")
        .await
        .expect("a valid request");
    let body = body_of(response).await;
    let document: Value = serde_json::from_slice(&body).expect("info.json is JSON");
    assert_eq!(
        document.get("id"),
        Some(&json!("https://images.example.org/iiif/3/rgb_pyramid.tif"))
    );
    assert_eq!(document.get("profile"), Some(&json!("level2")));
}

/// The application of a server that was told no `--public-base`.
///
/// # Errors
///
/// The fixture directory is missing.
fn app_without_a_base() -> io::Result<Arc<App>> {
    Ok(Arc::new(App {
        public_base: None,
        ..unshared_app()?
    }))
}

/// Answer a `GET` of `path` with these headers.
///
/// # Errors
///
/// The path is not a URI, or a header is not one.
async fn get_with(
    app: &Arc<App>,
    path: &str,
    headers: &[(&str, &str)],
) -> HttpResult<Response<Full<Bytes>>> {
    let request = headers
        .iter()
        .fold(Request::get(path), |request, &(name, value)| {
            request.header(name, value)
        });
    send(app, request).await
}

/// What the `id` and the canonical link start with, in either version, where a
/// request has these headers.
///
/// # Errors
///
/// A request is malformed, or its answer has no `id` or no link.
async fn addresses(
    app: &Arc<App>,
    headers: &[(&str, &str)],
) -> Result<Vec<String>, Box<dyn Error>> {
    let mut found = Vec::new();
    for (version, id) in [("3", "id"), ("2", "@id")] {
        let image = format!("/iiif/{version}/rgb_pyramid.tif");
        let info = get_with(app, &format!("{image}/info.json"), headers).await?;
        let document: Value = serde_json::from_slice(&body_of(info).await)?;
        let named = document.get(id).and_then(Value::as_str).ok_or("no id")?;
        let tile = get_with(app, &format!("{image}/full/16,/0/default.png"), headers).await?;
        let link = header(&tile, "link").ok_or("no link header")?;
        for address in [named, link.trim_start_matches('<')] {
            let (base, _) = address.split_once(&image).ok_or("another image")?;
            found.push(base.to_owned());
        }
    }
    Ok(found)
}

/// What a proxy that ends TLS sends beside the address it reaches this server
/// at.
const FORWARDED: [(&str, &str); 3] = [
    ("host", "127.0.0.1:6363"),
    ("x-forwarded-proto", "https"),
    ("x-forwarded-host", "images.example.org"),
];

#[tokio::test]
async fn the_address_a_proxy_forwards_is_the_documents() {
    let app = app_without_a_base().expect("the fixture root opens");
    let host = ("host", "127.0.0.1:6363");
    for (headers, base) in [
        (&FORWARDED[..], "https://images.example.org"),
        (&[], "http://127.0.0.1:6363"),
        (&[host], "http://127.0.0.1:6363"),
        (&[("host", "[::1]:6363")], "http://[::1]:6363"),
        (
            &[("host", "images.example.org:")],
            "http://images.example.org:",
        ),
        // The scheme and the host may come from different headers.
        (
            &[
                ("host", "images.example.org"),
                ("x-forwarded-proto", "https"),
            ],
            "https://images.example.org",
        ),
        (
            &[host, ("x-forwarded-host", "images.example.org:8443")],
            "http://images.example.org:8443",
        ),
        (
            &[host, ("forwarded", "proto=https;host=images.example.org")],
            "https://images.example.org",
        ),
        (
            &[
                ("forwarded", "for=192.0.2.60; Proto=HTTPS"),
                ("x-forwarded-proto", "http"),
                ("x-forwarded-host", "images.example.org"),
            ],
            "https://images.example.org",
        ),
        // `Forwarded` holds over the others.
        (
            &[
                FORWARDED[0],
                FORWARDED[1],
                FORWARDED[2],
                ("forwarded", "host=other.example.org;proto=http"),
            ],
            "http://other.example.org",
        ),
        // Quoted, as a host with a port is, and with a quoted separator.
        (
            &[(
                "forwarded",
                r#"by="a;host=b,c";host="images\.example.org:8443", host=other.example.org"#,
            )],
            "http://images.example.org:8443",
        ),
        // The first of a list, over its lines, and past an empty member.
        (
            &[
                ("x-forwarded-proto", ""),
                ("x-forwarded-proto", " , https, http"),
                ("x-forwarded-host", "images.example.org, 10.0.0.1"),
                ("x-forwarded-host", "10.0.0.2"),
            ],
            "https://images.example.org",
        ),
    ] {
        let found = addresses(&app, headers)
            .await
            .expect("the documents are served");
        assert_eq!(found, [base; 4], "{headers:?}");
    }
}

#[tokio::test]
async fn the_redirect_of_a_base_uri_leads_to_the_document() {
    let told = Arc::new(App {
        public_base: Some(
            PublicBase::new("--public-base", "https://example.org/images").expect("an address"),
        ),
        ..unshared_app().expect("the fixture root opens")
    });
    let untold = app_without_a_base().expect("the fixture root opens");
    let read = "Accept, Forwarded, X-Forwarded-Proto, X-Forwarded-Host, Host";
    let secure = [("x-forwarded-proto", "https")];
    for (app, start, vary) in [
        (&told, "https://example.org/images/", None),
        (&untold, "https://127.0.0.1:6363/", Some(read)),
    ] {
        for (version, name) in [("3", "id"), ("2", "@id")] {
            let image = format!("/iiif/{version}/rgb_pyramid.tif");
            let redirect = get_with(app, &image, &secure)
                .await
                .expect("a valid request");
            assert_eq!(redirect.status(), StatusCode::SEE_OTHER);
            assert_eq!(header(&redirect, "vary"), vary, "{image}");
            let info = get_with(app, &format!("{image}/info.json"), &secure)
                .await
                .expect("a valid request");
            let document: Value =
                serde_json::from_slice(&body_of(info).await).expect("info.json is JSON");
            let id = document
                .get(name)
                .and_then(Value::as_str)
                .expect("the document has an id");
            assert!(id.starts_with(start), "{id}");
            assert_eq!(
                header(&redirect, "location"),
                Some(format!("{id}/info.json").as_str())
            );
        }
    }
}

#[tokio::test]
async fn a_public_base_holds_over_what_a_request_says() {
    let app = app().expect("the fixture root opens");
    let base = "https://images.example.org";
    for headers in [
        &[("host", "other.example.org")][..],
        &[("x-forwarded-host", "other.example.org")],
        &[("x-forwarded-proto", "ftp")],
        &[("forwarded", "proto=http;host=other.example.org")],
    ] {
        let found = addresses(&app, headers)
            .await
            .expect("the documents are served");
        assert_eq!(found, [base; 4], "{headers:?}");
    }
}

#[tokio::test]
async fn an_info_json_varies_with_what_its_address_is_read_from() {
    let path = "/iiif/3/rgb_pyramid.tif/info.json";
    let told = app().expect("the fixture root opens");
    let untold = app_without_a_base().expect("the fixture root opens");
    let read = "Accept, Forwarded, X-Forwarded-Proto, X-Forwarded-Host, Host";
    // A header that is absent has left the address to another.
    for headers in [&FORWARDED[..], &[]] {
        for (app, vary) in [(&told, "Accept"), (&untold, read)] {
            let response = get_with(app, path, headers).await.expect("a valid request");
            assert_eq!(header(&response, "vary"), Some(vary), "{headers:?}");
        }
    }
    // No byte of an image depends on them.
    let image = get(&untold, "/iiif/3/rgb_pyramid.tif/full/16,/0/default.png")
        .await
        .expect("a valid request");
    assert_eq!(header(&image, "vary"), None);
}

#[tokio::test]
async fn a_forwarded_address_that_is_none_is_refused_by_its_header() {
    let app = app_without_a_base().expect("the fixture root opens");
    let no_host = "needs a host, with a port or without";
    let no_scheme = "needs http or https";
    for (header, refusal) in [
        (
            ("x-forwarded-proto", "ftp"),
            format!("X-Forwarded-Proto {no_scheme}"),
        ),
        (
            ("x-forwarded-host", "h/images"),
            format!("X-Forwarded-Host {no_host}"),
        ),
        (
            ("forwarded", r#"host="x y""#),
            format!("Forwarded {no_host}"),
        ),
        (("forwarded", "proto=ftp"), format!("Forwarded {no_scheme}")),
    ] {
        for path in ["", "/info.json", "/full/16,/0/default.png"] {
            let response = get_with(&app, &format!("/iiif/3/rgb_pyramid.tif{path}"), &[header])
                .await
                .expect("a valid request");
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{header:?}");
            assert_eq!(body_of(response).await, format!("{refusal}\n"));
        }
    }
}

/// The status and the whole answer to a raw request, on a connection of its
/// own. The request ends the connection.
///
/// # Errors
///
/// The answer has no status, or does not come whole.
async fn raw(app: &Arc<App>, request: &[u8]) -> Result<(u16, String), Box<dyn Error>> {
    let (mut client, server) = duplex(1 << 16);
    let service = service_fn(|req| async move {
        let handler = Arc::clone(app);
        Ok::<_, Infallible>(handler.handle(req).await)
    });
    client.write_all(request).await?;
    http1::Builder::new()
        .serve_connection(TokioIo::new(server), service)
        .await?;
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).await?;
    let text = String::from_utf8_lossy(&answer).into_owned();
    let status = text.split(' ').nth(1).ok_or("no status")?.parse()?;
    Ok((status, text))
}

/// RFC 9112, section 3.2.
#[tokio::test]
async fn a_request_is_held_to_the_rule_on_host() {
    let told = app().expect("the fixture root opens");
    let untold = app_without_a_base().expect("the fixture root opens");
    let info = "/iiif/3/rgb_pyramid.tif/info.json";
    for app in [&told, &untold] {
        for path in [info, "/healthz"] {
            for (hosts, refusal) in [
                ("", "an HTTP/1.1 request needs a Host header\n"),
                ("Host: a\r\nHost: b\r\n", "Host is given more than once\n"),
            ] {
                let request = format!("GET {path} HTTP/1.1\r\nConnection: close\r\n{hosts}\r\n");
                let (status, answer) = raw(app, request.as_bytes()).await.expect("an answer");
                assert_eq!(status, 400, "{request}");
                assert!(answer.ends_with(refusal), "{answer}");
            }
        }
    }
    for (request, status, text) in [
        // The target names the host where it is an absolute address.
        (
            format!(
                "GET http://images.example.org:8080{info} HTTP/1.1\r\n\
                 Host: other.example.org\r\nConnection: close\r\n\r\n"
            ),
            200,
            "\"id\":\"http://images.example.org:8080/iiif/3/rgb_pyramid.tif\"",
        ),
        // HTTP/1.0 asks for no `Host`.
        (format!("GET {info} HTTP/1.0\r\n\r\n"), 400, "--public-base"),
        (
            "GET /healthz HTTP/1.0\r\n\r\n".to_owned(),
            200,
            "\r\n\r\nok\n",
        ),
    ] {
        let (answered, answer) = raw(&untold, request.as_bytes()).await.expect("an answer");
        assert_eq!(answered, status, "{request}");
        assert!(answer.contains(text), "{answer}");
    }
}

#[tokio::test]
async fn a_host_that_is_none_is_refused_on_every_path() {
    let app = app().expect("the fixture root opens");
    for path in [
        "/iiif/3/rgb_pyramid.tif",
        "/iiif/3/rgb_pyramid.tif/info.json",
        "/healthz",
        "/metrics",
        "/nowhere",
    ] {
        for host in [
            &b"a b"[..],
            b"h/../x",
            b"x\"y",
            b":80",
            b"user@h",
            b"h:http",
            b"h\xe9",
        ] {
            let line = format!("GET {path} HTTP/1.1\r\nConnection: close\r\nHost: ");
            let request = [line.as_bytes(), host, b"\r\n\r\n"].concat();
            let (status, answer) = raw(&app, &request).await.expect("an answer");
            assert_eq!(status, 400, "{path}: {host:?}");
            let why = if host.is_ascii() {
                "\r\n\r\nHost needs a host, with a port or without\n"
            } else {
                "\r\n\r\nHost: failed to convert header to a str\n"
            };
            assert!(answer.ends_with(why), "{answer}");
        }
        let target =
            format!("GET http://user@h{path} HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n");
        let (status, answer) = raw(&app, target.as_bytes()).await.expect("an answer");
        assert_eq!(status, 400, "{target}");
        let why = "the request target needs a host, with a port or without\n";
        assert!(answer.ends_with(why), "{answer}");
    }
}

/// HTTP/1.0 asks for no `Host`, and an empty one names no host.
#[tokio::test]
async fn a_request_that_names_no_host_gets_no_address() {
    let told = app().expect("the fixture root opens");
    let untold = app_without_a_base().expect("the fixture root opens");
    for (path, with_a_base, without) in [
        ("/iiif/3/rgb_pyramid.tif/info.json", 200, 400),
        ("/iiif/3/rgb_pyramid.tif/full/16,/0/default.png", 200, 400),
        ("/iiif/3/rgb_pyramid.tif", 303, 400),
        ("/healthz", 200, 200),
        ("/metrics", 200, 200),
        ("/nowhere", 404, 404),
    ] {
        for request in [
            format!("GET {path} HTTP/1.0\r\n\r\n"),
            format!("GET {path} HTTP/1.1\r\nHost:\r\nConnection: close\r\n\r\n"),
        ] {
            for (app, expected) in [(&told, with_a_base), (&untold, without)] {
                let (status, answer) = raw(app, request.as_bytes()).await.expect("an answer");
                assert_eq!(status, expected, "{request}");
                assert_eq!(
                    answer.ends_with(
                        "no Host was sent, or an empty one, and the server was started without \
                         --public-base\n"
                    ),
                    status == 400,
                    "{answer}"
                );
            }
        }
    }
    // A proxy may name the host where the request does not.
    let (forwarded, answer) = raw(
        &untold,
        b"GET /iiif/3/rgb_pyramid.tif/info.json HTTP/1.0\r\n\
          X-Forwarded-Host: images.example.org\r\n\r\n",
    )
    .await
    .expect("an answer");
    assert_eq!(forwarded, 200);
    assert!(
        answer.contains("\"id\":\"http://images.example.org/"),
        "{answer}"
    );
}

#[tokio::test]
async fn image_carries_canonical_link() {
    let app = app().expect("the fixture root opens");
    let response = get(
        &app,
        "/iiif/3/rgb_pyramid.tif/0,0,512,512/256,/0/default.jpg",
    )
    .await
    .expect("a valid request");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "content-type"), Some("image/jpeg"));
    let link = header(&response, "link").expect("a link header");
    assert!(
        link.contains(concat!(
            "<https://images.example.org/iiif/3/rgb_pyramid.tif",
            "/0,0,512,512/256,256/0/default.jpg>;rel=\"canonical\""
        )),
        "unexpected link: {link}"
    );
    assert!(link.contains("rel=\"profile\""));
}

#[tokio::test]
async fn the_canonical_quality_is_default_where_the_picture_is() {
    let app = app().expect("the fixture root opens");
    for (version, master, asked, canonical) in ["3", "2"].into_iter().flat_map(|version| {
        [
            ("rgb_pyramid.tif", "color", "default"),
            ("rgb_pyramid.tif", "gray", "gray"),
            ("rgb_pyramid.tif", "bitonal", "bitonal"),
            ("layout_gray16.tif", "color", "default"),
            ("layout_gray16.tif", "gray", "default"),
            ("layout_gray16.tif", "bitonal", "bitonal"),
            ("gray_plain.jpg", "color", "default"),
            ("gray_plain.jpg", "gray", "default"),
            ("gray_plain.jpg", "bitonal", "bitonal"),
        ]
        .map(|(master, asked, canonical)| (version, master, asked, canonical))
    }) {
        let of = |quality: &str| format!("/iiif/{version}/{master}/full/16,/0/{quality}.png");
        let row = of(asked);
        let response = get(&app, &row).await.expect("a valid request");
        let default = get(&app, &of("default")).await.expect("a valid request");
        assert_eq!(response.status(), StatusCode::OK, "{row}");
        let link = header(&response, "link").expect("a link header");
        assert!(
            link.contains(&format!("/0/{canonical}.png>;rel=\"canonical\"")),
            "{row}: {link}"
        );
        let is_default = canonical == "default";
        assert_eq!(
            header(&response, "etag") == header(&default, "etag"),
            is_default,
            "{row}"
        );
        // A strong tag is of the bytes.
        assert_eq!(
            body_of(response).await == body_of(default).await,
            is_default,
            "{row}"
        );
    }
}

#[tokio::test]
async fn a_number_past_its_type_is_read_as_its_largest() {
    let app = app().expect("the fixture root opens");
    let of = |request: &str| format!("/iiif/3/rgb_pyramid.tif/{request}/default.jpg");
    for (past, largest) in [
        ("0,0,4294967296,10/max/0", "0,0,4294967295,10/max/0"),
        ("full/!4294967296,100/0", "full/!4294967295,100/0"),
    ] {
        let response = get(&app, &of(past)).await.expect("a valid request");
        let same = get(&app, &of(largest)).await.expect("a valid request");
        assert_eq!(response.status(), StatusCode::OK, "{past}");
        assert_eq!(header(&response, "etag"), header(&same, "etag"), "{past}");
        assert!(body_of(response).await == body_of(same).await, "{past}");
    }
    let nines = "9".repeat(400);
    for (request, refusal) in [
        (
            "4294967296,0,1,1/max/0".to_owned(),
            "region is outside the image bounds\n".to_owned(),
        ),
        (
            format!("full/max/{nines}"),
            format!("rotation is past 360 degrees: \"{nines}\"\n"),
        ),
    ] {
        let response = get(&app, &of(&request)).await.expect("a valid request");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{request}");
        assert_eq!(body_of(response).await, refusal);
    }
}

#[tokio::test]
async fn a_box_larger_than_the_image_returns_it_at_its_own_size() {
    let app = app().expect("the fixture root opens");
    let response = get(
        &app,
        "/iiif/3/rgb_pyramid.tif/full/!2000,3000/0/default.jpg",
    )
    .await
    .expect("a valid request");
    assert_eq!(response.status(), StatusCode::OK);
    let image = SimpleMaster::from_jpeg(
        body_of(response).await.into(),
        DEFAULT_MAX_DECODE_PIXELS,
        &Engine::default(),
    )
    .expect("the body is a JPEG");
    let (width, height) = image.dimensions();
    assert_eq!((width.get(), height.get()), (1024, 768));
}

#[tokio::test]
async fn head_returns_headers_without_body() {
    let app = app().expect("the fixture root opens");
    let response = send(&app, Request::head("/iiif/3/rgb_pyramid.tif/info.json"))
        .await
        .expect("a valid request");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "content-type"), Some(LD_JSON));
    let body = body_of(response).await;
    assert!(body.is_empty());
}

#[tokio::test]
async fn options_preflight() {
    let app = app().expect("the fixture root opens");
    let response = send(&app, Request::options("/iiif/3/x"))
        .await
        .expect("a valid request");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    for name in ["allow", "access-control-allow-methods"] {
        assert_eq!(
            header(&response, name),
            Some("GET, HEAD, OPTIONS"),
            "{name}"
        );
    }
}

#[tokio::test]
async fn every_answer_carries_the_cors_header() {
    let app = app().expect("the fixture root opens");
    let info = "/iiif/3/rgb_pyramid.tif/info.json";
    for (request, status) in [
        (Request::get(info), StatusCode::OK),
        (
            Request::get(info).header("if-none-match", "*"),
            StatusCode::NOT_MODIFIED,
        ),
        (
            Request::get("/iiif/3/rgb_pyramid.tif/full/nope/0/default.jpg"),
            StatusCode::BAD_REQUEST,
        ),
        (
            Request::get("/iiif/3/missing.tif/info.json"),
            StatusCode::NOT_FOUND,
        ),
        (Request::post(info), StatusCode::METHOD_NOT_ALLOWED),
        (Request::options(info), StatusCode::NO_CONTENT),
    ] {
        let response = send(&app, request).await.expect("a valid request");
        assert_eq!(response.status(), status);
        assert_eq!(
            header(&response, "access-control-allow-origin"),
            Some("*"),
            "{status}"
        );
    }
}

#[tokio::test]
async fn a_405_names_the_allowed_methods() {
    let app = app().expect("the fixture root opens");
    let response = send(&app, Request::post("/iiif/3/rgb_pyramid.tif/info.json"))
        .await
        .expect("a valid request");
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(header(&response, "allow"), Some("GET, HEAD, OPTIONS"));
    assert_eq!(body_of(response).await, "only GET and HEAD\n");
}

#[tokio::test]
async fn error_semantics() {
    let app = app().expect("the fixture root opens");
    for (path, status) in [
        // Unknown identifier.
        ("/iiif/3/missing.tif/info.json", StatusCode::NOT_FOUND),
        // Raw slash in identifier: the wrong number of segments.
        ("/iiif/3/a/b/full/max/0/default.jpg", StatusCode::NOT_FOUND),
        // Malformed size.
        (
            "/iiif/3/rgb_pyramid.tif/full/nope/0/default.jpg",
            StatusCode::BAD_REQUEST,
        ),
        // Arbitrary rotation is implemented (canvas grows, corners filled).
        (
            "/iiif/3/rgb_pyramid.tif/full/max/45/default.jpg",
            StatusCode::OK,
        ),
        // The complete output table encodes — webp included (lossless).
        (
            "/iiif/3/rgb_pyramid.tif/full/max/0/default.webp",
            StatusCode::OK,
        ),
        // Traversal.
        (
            "/iiif/3/..%2Fsecret/full/max/0/default.jpg",
            StatusCode::NOT_FOUND,
        ),
    ] {
        let response = get(&app, path).await.expect("a valid request");
        assert_eq!(response.status(), status, "{path}");
    }
    let posted = send(&app, Request::post("/iiif/3/rgb_pyramid.tif/info.json"))
        .await
        .expect("a valid request");
    assert_eq!(posted.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn an_encoded_parameter_is_the_request_it_spells() {
    let app = app().expect("the fixture root opens");
    // 2.1 has no `^`.
    let upscaled = [
        (
            "3",
            "full/^300,/0/default.jpg",
            "full/%5E300,/0/default.jpg",
        ),
        (
            "3",
            "full/^300,/0/default.jpg",
            "full/%5e300%2C/0/default.jpg",
        ),
    ];
    let shared = ["3", "2"].into_iter().flat_map(|version| {
        [
            ("full/!64,64/0/default.jpg", "full/%2164,64/0/default.jpg"),
            (
                "pct:0,0,5,5/max/0/default.jpg",
                "pct%3A0,0,5,5/max/0/default.jpg",
            ),
            (
                "0,0,64,64/max/!90/default.jpg",
                "0%2C0%2C64%2C64/max/%2190/default.jpg",
            ),
            ("full/64,/0/default.jpg", "full/64,/0/default%2Ejpg"),
        ]
        .map(|(plain, encoded)| (version, plain, encoded))
    });
    for (version, plain, encoded) in upscaled.into_iter().chain(shared) {
        let of = |request: &str| format!("/iiif/{version}/rgb_pyramid.tif/{request}");
        let row = of(encoded);
        let response = get(&app, &row).await.expect("a valid request");
        let same = get(&app, &of(plain)).await.expect("a valid request");
        assert_eq!(response.status(), StatusCode::OK, "{row}");
        assert_eq!(same.status(), StatusCode::OK, "{row}");
        for name in ["link", "etag"] {
            let value = header(&response, name);
            assert!(value.is_some(), "{row}: {name}");
            assert_eq!(value, header(&same, name), "{row}: {name}");
        }
        assert!(body_of(response).await == body_of(same).await, "{row}");
    }
}

#[tokio::test]
async fn a_caret_is_refused_by_name_on_2_1_however_it_is_written() {
    let app = app().expect("the fixture root opens");
    for size in ["^300,", "%5E300,"] {
        let path = format!("/iiif/2/rgb_pyramid.tif/full/{size}/0/default.jpg");
        let response = get(&app, &path).await.expect("a valid request");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            body_of(response).await,
            "malformed size: \"^300,\"\n",
            "{path}"
        );
    }
}

#[tokio::test]
async fn an_encoded_info_json_is_the_document() {
    let app = app().expect("the fixture root opens");
    for version in ["3", "2"] {
        let of = |document: &str| format!("/iiif/{version}/rgb_pyramid.tif/{document}");
        let encoded = get(&app, &of("info%2Ejson"))
            .await
            .expect("a valid request");
        let plain = get(&app, &of("info.json")).await.expect("a valid request");
        assert_eq!(encoded.status(), StatusCode::OK, "{version}");
        assert_eq!(body_of(encoded).await, body_of(plain).await, "{version}");
    }
}

#[tokio::test]
async fn a_path_of_no_known_shape_names_no_resource() {
    let app = app().expect("the fixture root opens");
    for path in [
        // The server's own names are matched as they are sent.
        "/%6Detrics",
        "/%68ealthz",
        "/iiif/%33/rgb_pyramid.tif/info.json",
        "/%69iif/3/rgb_pyramid.tif/info.json",
        // An encoded slash separates nothing.
        "/iiif%2F3/rgb_pyramid.tif/info.json",
        "/iiif/3/rgb_pyramid.tif/full%2Fmax/0/default.jpg",
        // A segment is decoded once.
        "/iiif/3/rgb_pyramid.tif/info%252Ejson",
        // And one that does not decode is no document.
        "/iiif/3/rgb_pyramid.tif/info%2.json",
        "/iiif/4/rgb_pyramid.tif/info.json",
        "/iiif/3",
        "/iiif/3/rgb_pyramid.tif/",
        "/iiif/3/rgb_pyramid.tif/full/max/0/default.jpg/",
        "//healthz",
        "/healthz/",
    ] {
        let response = get(&app, path).await.expect("a valid request");
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body_of(response).await, "no such resource\n", "{path}");
    }
}

#[tokio::test]
async fn a_size_that_does_not_decode_to_one_is_refused_by_name() {
    let app = app().expect("the fixture root opens");
    for (version, size, named) in ["3", "2"].into_iter().flat_map(|version| {
        [
            // One segment, whose slash separates nothing.
            ("max%2F0", "max/0"),
            // Decoded once.
            ("%255Emax", "%5Emax"),
            // Not an escape, and not UTF-8.
            ("%5", "%5"),
            ("%FF", "%FF"),
        ]
        .map(|(size, named)| (version, size, named))
    }) {
        let path = format!("/iiif/{version}/rgb_pyramid.tif/full/{size}/0/default.jpg");
        let response = get(&app, &path).await.expect("a valid request");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            body_of(response).await,
            format!("malformed size: \"{named}\"\n"),
            "{path}"
        );
    }
}

#[tokio::test]
async fn a_path_with_no_identifier_names_no_resource() {
    let app = app().expect("the fixture root opens");
    for (path, message) in [
        ("/iiif/3/", "no such resource\n"),
        ("/iiif/2/", "no such resource\n"),
        ("/iiif/3/..", "unknown identifier\n"),
    ] {
        let response = get(&app, path).await.expect("a valid request");
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body_of(response).await, message, "{path}");
    }
}

#[tokio::test]
async fn resident_pixel_ceiling_refusal_is_a_403_not_a_500() {
    // A master whose declared dimensions exceed the whole-decode ceiling
    // is refused, not broken: the status must say "deliberate limit"
    // (403, the Image API's refused-operation status) rather than
    // "corrupt master" 500, and the body must carry the conversion
    // advice.
    let app = app().expect("the fixture root opens");
    let response = get(
        &app,
        "/iiif/3/bomb_declared_512x16777335.png/full/max/0/default.jpg",
    )
    .await
    .expect("a valid request");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = body_of(response).await;
    let text = str::from_utf8(&body).expect("the refusal is text");
    assert!(
        text.contains("limit exceeded") && text.contains("pyramidal"),
        "refusal body must name the limit and the fix: {text}"
    );
}

/// The fixture is 512×384, which is 196,608 pixels.
#[tokio::test]
async fn the_ceiling_on_a_master_decoded_whole_is_the_one_asked_for() {
    for (ceiling, status) in [
        ("196608", StatusCode::OK),
        ("196607", StatusCode::FORBIDDEN),
    ] {
        let app = app_told(&["--max-decode-pixels", ceiling]).expect("the flag is taken");
        for path in [
            "/iiif/3/rgb_plain.png/info.json",
            "/iiif/3/rgb_plain.png/full/64,/0/default.jpg",
        ] {
            let response = get(&app, path).await.expect("a valid request");
            assert_eq!(response.status(), status, "{ceiling}: {path}");
        }
    }
}

#[tokio::test]
async fn a_file_that_declares_far_more_than_it_holds_is_answered_at_once() {
    // 130 bytes that declare 65536×32768 pixels in 1,024 tiles, and hold one
    // tile-part with no data: `j2k` 0.15.0 walked every block they could have
    // held.
    let app = Arc::new(App {
        roots: Roots::One(SourceRoot::Local(
            LocalRoot::new(&repository("fuzz/corpus/master_open")).expect("the corpus opens"),
        )),
        ..unshared_app().expect("the fixture root opens")
    });
    let response = timeout(
        Duration::from_secs(5),
        get(
            &app,
            "/iiif/3/empty_tiles_1024_thumbnail.j2c/full/!64,64/0/default.jpg",
        ),
    )
    .await
    .expect("an answer within five seconds")
    .expect("a valid request");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body_of(response).await,
        "corrupt master: JP2 plan: the codestream lacks 1023 of its 1024 tiles\n"
    );
}

#[tokio::test]
async fn an_output_past_the_format_ceiling_is_the_clients_error() {
    // JPEG holds 65535 pixels a side. The published limits here allow
    // more, so it is the encoder that refuses, not the evaluation.
    let app = Arc::new(App {
        limits: limits(100_000).expect("no limit is zero"),
        ..unshared_app().expect("the fixture root opens")
    });
    let widest = get(
        &app,
        "/iiif/3/rgb_pyramid.tif/0,0,256,1/^65535,1/0/default.jpg",
    )
    .await
    .expect("a valid request");
    assert_eq!(widest.status(), StatusCode::OK);
    let refused = get(
        &app,
        "/iiif/3/rgb_pyramid.tif/0,0,256,1/^65536,1/0/default.jpg",
    )
    .await
    .expect("a valid request");
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_of(refused).await, "output too large for this format\n");
}

#[tokio::test]
async fn the_largest_output_the_limits_allow_is_made_in_every_format() {
    // The limits `serve` publishes where it is told none.
    let edge = NonZero::new(8192).expect("not zero");
    let area = NonZero::new(32 * 1024 * 1024).expect("not zero");
    let app = Arc::new(App {
        limits: Limits::new(edge, edge, area),
        ..unshared_app().expect("the fixture root opens")
    });
    // The answers become the masters of a second server.
    let scratch = TempDir::new().expect("a scratch directory");
    let again = Arc::new(App {
        roots: Roots::One(SourceRoot::Local(
            LocalRoot::new(scratch.path()).expect("the root opens"),
        )),
        limits: Limits::new(edge, edge, area),
        ..unshared_app().expect("the fixture root opens")
    });
    for master in ["rgb_pyramid.tif", "layout_gray16.tif"] {
        for format in ["jpg", "png", "jp2", "tif", "webp", "pdf", "gif"] {
            let response = get(
                &app,
                &format!("/iiif/3/{master}/full/^max/0/default.{format}"),
            )
            .await
            .expect("a valid request");
            let status = response.status();
            let body = body_of(response).await;
            assert_eq!(
                status,
                StatusCode::OK,
                "{master} {format}: {}",
                String::from_utf8_lossy(&body)
            );
            let file = scratch.path().join(format!("{master}.{format}"));
            fs::write(&file, &body).expect("the answer is written");
            // Both masters are 4:3, and a pixel more a side is past the area.
            let (mut asked, size) = if format == "jp2" {
                // Not every build of libvips reads one.
                let mut dump = Command::new("opj_dump");
                dump.arg("-i");
                (dump, &["x0=0, y0=0", "x1=6688, y1=5016"][..])
            } else {
                (Command::new("vipsheader"), &[": 6688x5016 "][..])
            };
            let header = output(asked.arg(&file)).expect("the tool runs");
            let said = String::from_utf8_lossy(&header.stdout);
            assert!(
                size.iter().all(|part| said.contains(part)),
                "{format}: {header:?}"
            );
        }
        let mut decoded = Vec::new();
        for format in ["png", "jp2"] {
            let path = format!("/iiif/3/{master}.{format}/full/max/0/default.tif");
            let response = get(&again, &path).await.expect("a valid request");
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            decoded.push(body_of(response).await);
        }
        assert!(
            matches!(&*decoded, [png, jp2] if png == jp2),
            "{master}: the JP2 does not hold the PNG's pixels"
        );
    }
}

#[tokio::test]
async fn saturated_queue_returns_503_with_retry_after() {
    let app = Arc::new(App {
        // Zero admission permits: every request for an image is over capacity.
        admission: Arc::new(Semaphore::new(0)),
        decode_permits: Arc::new(Semaphore::new(1)),
        pool: pool(1, 0).expect("one worker"),
        ..unshared_app().expect("the fixture root opens")
    });
    let response = get(&app, "/iiif/3/rgb_pyramid.tif/full/max/0/default.jpg")
        .await
        .expect("a valid request");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(header(&response, "retry-after"), Some("2"));
}

#[tokio::test]
async fn info_json_waits_its_turn() {
    const INFO: &str = "/iiif/3/rgb_pyramid.tif/info.json";
    // One request is admitted at a time, and one beside this has the place.
    let app = Arc::new(App {
        admission: Arc::new(Semaphore::new(1)),
        ..unshared_app().expect("the fixture root opens")
    });
    let beside = app.admission.try_acquire().expect("a permit is left");
    let refused = get(&app, INFO).await.expect("a valid request");
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(header(&refused, "retry-after"), Some("2"));
    drop(beside);
    let served = get(&app, INFO).await.expect("a valid request");
    assert_eq!(served.status(), StatusCode::OK);
    // A client that holds it needs no master opened, and so no permit.
    let tag = header(&served, "etag").expect("a tag").to_owned();
    let _beside = app.admission.try_acquire().expect("the permit is back");
    let held = send(&app, Request::get(INFO).header("if-none-match", tag))
        .await
        .expect("a valid request");
    assert_eq!(held.status(), StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn info_json_is_read_by_a_worker() {
    let app = Arc::new(App {
        decode_permits: Arc::new(Semaphore::new(1)),
        ..unshared_app().expect("the fixture root opens")
    });
    let busy = app.decode_permits.try_acquire().expect("a worker is free");
    let answer = get(&app, "/iiif/3/rgb_pyramid.tif/info.json");
    let mut waiting = pin!(answer);
    assert!(
        timeout(Duration::from_millis(100), waiting.as_mut())
            .await
            .is_err(),
        "it is answered while the only worker is busy"
    );
    drop(busy);
    let served = waiting.await.expect("a valid request");
    assert_eq!(served.status(), StatusCode::OK);
}

#[tokio::test]
async fn v2_endpoint_semantics() {
    let app = app().expect("the fixture root opens");
    // v2 info.json: @id + profile array.
    let response = get(&app, "/iiif/2/rgb_pyramid.tif/info.json")
        .await
        .expect("a valid request");
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        header(&response, "link")
            .expect("a link header")
            .contains("image/2/level2.json")
    );
    // Image API 2.1, section 5.1: JSON-LD only when it is asked for.
    assert_eq!(header(&response, "content-type"), Some("application/json"));
    let json_ld = send(
        &app,
        Request::get("/iiif/2/rgb_pyramid.tif/info.json").header("accept", "application/ld+json"),
    )
    .await
    .expect("a valid request");
    assert_eq!(
        header(&json_ld, "content-type"),
        Some("application/ld+json;profile=\"http://iiif.io/api/image/2/context.json\"")
    );
    let body = body_of(response).await;
    let document: Value = serde_json::from_slice(&body).expect("info.json is JSON");
    assert_eq!(
        document.get("@context"),
        Some(&json!("http://iiif.io/api/image/2/context.json"))
    );
    assert_eq!(
        document.get("@id"),
        Some(&json!("https://images.example.org/iiif/2/rgb_pyramid.tif"))
    );
    assert_eq!(
        document.pointer("/profile/0"),
        Some(&json!("http://iiif.io/api/image/2/level2.json"))
    );

    // v2 base redirect stays inside /iiif/2/.
    let redirect = get(&app, "/iiif/2/rgb_pyramid.tif")
        .await
        .expect("a valid request");
    assert_eq!(
        header(&redirect, "location"),
        Some("https://images.example.org/iiif/2/rgb_pyramid.tif/info.json")
    );

    // sizeAboveFull: upscaling without ^ is legal in v2 …
    let enlarged = get(&app, "/iiif/2/rgb_pyramid.tif/full/1200,/0/default.jpg")
        .await
        .expect("a valid request");
    assert_eq!(enlarged.status(), StatusCode::OK);
    // … and the canonical link uses the v2 `w,` spelling.
    let link = header(&enlarged, "link").expect("a link header");
    assert!(
        link.contains("/iiif/2/rgb_pyramid.tif/full/1200,/0/default.jpg>"),
        "got {link}"
    );

    // `full` size and `^` behave per version: full is v2-only, ^ is v3-only,
    // and a v3 upscale still needs it.
    for (path, status) in [
        (
            "/iiif/2/rgb_pyramid.tif/full/full/0/default.jpg",
            StatusCode::OK,
        ),
        (
            "/iiif/2/rgb_pyramid.tif/full/^max/0/default.jpg",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/iiif/3/rgb_pyramid.tif/full/full/0/default.jpg",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/iiif/3/rgb_pyramid.tif/full/1200,/0/default.jpg",
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let versioned = get(&app, path).await.expect("a valid request");
        assert_eq!(versioned.status(), status, "{path}");
    }
}

#[tokio::test]
async fn etag_and_conditional_requests() {
    let app = app().expect("the fixture root opens");
    // info.json carries a strong ETag + Cache-Control.
    let response = get(&app, "/iiif/3/rgb_pyramid.tif/info.json")
        .await
        .expect("a valid request");
    let etag = header(&response, "etag").expect("an etag header");
    assert!(etag.starts_with('"') && etag.ends_with('"'), "strong ETag");
    assert_eq!(
        header(&response, "cache-control"),
        Some("public, max-age=3600")
    );

    // Revalidation → 304 with the same tag and no body.
    let revalidated = send(
        &app,
        Request::get("/iiif/3/rgb_pyramid.tif/info.json").header("if-none-match", etag),
    )
    .await
    .expect("a valid request");
    assert_eq!(revalidated.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(header(&revalidated, "etag"), Some(etag));
    let body = body_of(revalidated).await;
    assert!(body.is_empty());

    // Image ETags key on the CANONICAL request: two spellings of the same
    // pixels revalidate against one tag.
    let image = get(&app, "/iiif/3/rgb_pyramid.tif/full/512,/0/default.jpg")
        .await
        .expect("a valid request");
    let image_etag = header(&image, "etag").expect("an etag header");
    let respelled = send(
        &app,
        Request::get("/iiif/3/rgb_pyramid.tif/full/512,384/0/default.jpg")
            .header("if-none-match", image_etag),
    )
    .await
    .expect("a valid request");
    assert_eq!(
        respelled.status(),
        StatusCode::NOT_MODIFIED,
        "canonical-equivalent spelling must revalidate"
    );

    // A different request has a different tag.
    let other = get(&app, "/iiif/3/rgb_pyramid.tif/full/256,/0/default.jpg")
        .await
        .expect("a valid request");
    assert_ne!(header(&other, "etag"), Some(image_etag));

    // Wildcard matches.
    let wildcard = send(
        &app,
        Request::get("/iiif/3/rgb_pyramid.tif/full/512,/0/default.jpg")
            .header("if-none-match", "*"),
    )
    .await
    .expect("a valid request");
    assert_eq!(wildcard.status(), StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn the_cache_lifetime_is_the_one_asked_for() {
    for (flags, value) in [
        (&["--cache-max-age", "60"][..], "public, max-age=60"),
        (&[], "public, max-age=3600"),
    ] {
        let app = app_told(flags).expect("the flags are taken");
        for path in [
            "/iiif/3/rgb_pyramid.tif/info.json",
            "/iiif/3/rgb_pyramid.tif/full/64,/0/default.jpg",
        ] {
            let response = get(&app, path).await.expect("a valid request");
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert_eq!(header(&response, "cache-control"), Some(value), "{path}");
        }
    }
}

#[tokio::test]
async fn a_304_carries_the_validators_of_its_200() {
    let app = app().expect("the fixture root opens");
    for path in [
        "/iiif/3/rgb_pyramid.tif/info.json",
        "/iiif/2/rgb_pyramid.tif/info.json",
        "/iiif/3/rgb_pyramid.tif/full/64,/0/default.jpg",
    ] {
        let fresh = get(&app, path).await.expect("a valid request");
        assert_eq!(fresh.status(), StatusCode::OK, "{path}");
        let etag = header(&fresh, "etag").expect("an etag header");
        let revalidated = send(&app, Request::get(path).header("if-none-match", etag))
            .await
            .expect("a valid request");
        assert_eq!(revalidated.status(), StatusCode::NOT_MODIFIED, "{path}");
        for name in ["etag", "cache-control", "vary"] {
            assert_eq!(
                header(&revalidated, name),
                header(&fresh, name),
                "{path}: {name}"
            );
        }
    }
}

#[tokio::test]
async fn each_media_type_of_an_info_json_has_its_own_tag() {
    let app = app().expect("the fixture root opens");
    for path in [
        "/iiif/3/rgb_pyramid.tif/info.json",
        "/iiif/2/rgb_pyramid.tif/info.json",
    ] {
        for (asked, other) in [
            ("application/json", "application/ld+json"),
            ("application/ld+json", "application/json"),
        ] {
            let held = send(&app, Request::get(path).header("accept", other))
                .await
                .expect("a valid request");
            let held_tag = header(&held, "etag").expect("an etag header");
            let response = send(
                &app,
                Request::get(path)
                    .header("accept", asked)
                    .header("if-none-match", held_tag),
            )
            .await
            .expect("a valid request");
            assert_eq!(response.status(), StatusCode::OK, "{path}: {asked}");
            assert_ne!(header(&response, "etag"), Some(held_tag), "{path}: {asked}");
        }
    }
}

#[tokio::test]
async fn a_changed_limit_changes_the_tags_it_reaches() {
    let wide = app().expect("the fixture root opens");
    let narrow = Arc::new(App {
        limits: limits(512).expect("no limit is zero"),
        ..unshared_app().expect("the fixture root opens")
    });
    // The image is 1024 pixels wide.
    for (path, reached) in [
        ("/iiif/3/rgb_pyramid.tif/info.json", true),
        ("/iiif/3/rgb_pyramid.tif/full/max/0/default.jpg", true),
        ("/iiif/3/rgb_pyramid.tif/full/64,/0/default.jpg", false),
    ] {
        let before = get(&wide, path).await.expect("a valid request");
        let after = get(&narrow, path).await.expect("a valid request");
        let before_tag = header(&before, "etag").expect("an etag header");
        let after_tag = header(&after, "etag").expect("an etag header");
        assert_eq!(before_tag != after_tag, reached, "{path}");
    }
}

#[tokio::test]
async fn a_changed_quality_is_another_validator() {
    let at_85 = app().expect("the fixture root opens");
    let again = app().expect("the fixture root opens");
    let at_60 = Arc::new(App {
        jpeg_quality: JpegQuality::new(60).expect("the encoder has it"),
        ..unshared_app().expect("the fixture root opens")
    });
    // A PDF holds a JPEG, and a PNG does not.
    for (format, reached) in [("jpg", true), ("pdf", true), ("png", false)] {
        let path = format!("/iiif/3/rgb_pyramid.tif/full/64,/0/default.{format}");
        let held = get(&at_85, &path).await.expect("a valid request");
        let tag = header(&held, "etag").expect("an etag header");
        let same = get(&again, &path).await.expect("a valid request");
        assert_eq!(header(&same, "etag"), Some(tag), "{format}");
        let other = get(&at_60, &path).await.expect("a valid request");
        assert_eq!(header(&other, "etag") != Some(tag), reached, "{format}");
        // Whoever holds the first answer is sent the new bytes.
        let asked = get_with(&at_60, &path, &[("if-none-match", tag)])
            .await
            .expect("a valid request");
        let status = if reached {
            StatusCode::OK
        } else {
            StatusCode::NOT_MODIFIED
        };
        assert_eq!(asked.status(), status, "{format}");
    }
}

#[tokio::test]
async fn a_changed_public_base_changes_the_info_json_tag() {
    let before = app().expect("the fixture root opens");
    let after = Arc::new(App {
        public_base: Some(
            PublicBase::new("--public-base", "https://moved.example.org").expect("an address"),
        ),
        ..unshared_app().expect("the fixture root opens")
    });
    let path = "/iiif/3/rgb_pyramid.tif/info.json";
    let old = get(&before, path).await.expect("a valid request");
    let new = get(&after, path).await.expect("a valid request");
    let old_tag = header(&old, "etag").expect("an etag header");
    let new_tag = header(&new, "etag").expect("an etag header");
    assert_ne!(old_tag, new_tag);
}

#[tokio::test]
async fn if_none_match_reads_a_list_of_tags() {
    let app = app().expect("the fixture root opens");
    for path in [
        "/iiif/3/rgb_pyramid.tif/info.json",
        "/iiif/3/rgb_pyramid.tif/full/64,/0/default.jpg",
    ] {
        let fresh = get(&app, path).await.expect("a valid request");
        let etag = header(&fresh, "etag").expect("an etag header");
        for (candidates, status) in [
            ("*".to_owned(), StatusCode::NOT_MODIFIED),
            (etag.to_owned(), StatusCode::NOT_MODIFIED),
            (format!("W/{etag}"), StatusCode::NOT_MODIFIED),
            (format!("\"other\", {etag}"), StatusCode::NOT_MODIFIED),
            ("\"other\"".to_owned(), StatusCode::OK),
        ] {
            let response = send(
                &app,
                Request::get(path).header("if-none-match", &candidates),
            )
            .await
            .expect("a valid request");
            assert_eq!(response.status(), status, "{path}: {candidates}");
        }
    }
}

#[tokio::test]
async fn if_none_match_reads_every_header_line() {
    let app = app().expect("the fixture root opens");
    for path in [
        "/iiif/3/rgb_pyramid.tif/info.json",
        "/iiif/3/rgb_pyramid.tif/full/64,/0/default.jpg",
    ] {
        let fresh = get(&app, path).await.expect("a valid request");
        let etag = header(&fresh, "etag").expect("an etag header");
        for (first, second, status) in [
            ("\"other\"", etag, StatusCode::NOT_MODIFIED),
            (etag, "\"other\"", StatusCode::NOT_MODIFIED),
            ("\"other\"", "\"another\"", StatusCode::OK),
        ] {
            let response = send(
                &app,
                Request::get(path)
                    .header("if-none-match", first)
                    .header("if-none-match", second),
            )
            .await
            .expect("a valid request");
            assert_eq!(response.status(), status, "{path}: {first} then {second}");
        }
    }
}

#[tokio::test]
async fn a_replaced_master_has_a_new_etag() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("a_replaced_master_has_a_new_etag");
    fs::create_dir_all(&root).expect("the scratch root is writable");
    let app = Arc::new(App {
        roots: Roots::One(SourceRoot::Local(
            LocalRoot::new(&root).expect("the scratch root opens"),
        )),
        ..unshared_app().expect("the fixture root opens")
    });
    let fixtures = repository("tests/fixtures");
    let mut tags = Vec::new();
    // The same file at a later time, then another length at that time.
    for (fixture, modified) in [
        ("rgb_plain.png", 1_000),
        ("rgb_plain.png", 2_000),
        ("rgb_plain.jpg", 2_000),
    ] {
        let pixels = fs::read(fixtures.join(fixture)).expect("the fixture is readable");
        let master = root.join("master");
        fs::write(&master, pixels).expect("the scratch root is writable");
        File::options()
            .write(true)
            .open(&master)
            .and_then(|file| file.set_modified(UNIX_EPOCH + Duration::from_secs(modified)))
            .expect("the master's time can be set");
        for path in [
            "/iiif/3/master/info.json",
            "/iiif/3/master/full/max/0/default.png",
        ] {
            let response = get(&app, path).await.expect("a valid request");
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            tags.push(
                header(&response, "etag")
                    .expect("an etag header")
                    .to_owned(),
            );
        }
    }
    let distinct: BTreeSet<&String> = tags.iter().collect();
    assert_eq!(distinct.len(), 6, "{tags:?}");
}

#[tokio::test]
async fn a_named_root_is_the_first_segment_of_the_identifier() {
    let scratch = TempDir::new().expect("a scratch directory");
    let fixtures = repository("tests/fixtures");
    // One name in both roots, for masters of different sizes.
    let roots = [("a", "rgb_plain.png"), ("b", "rgb_pyramid.tif")].map(|(name, fixture)| {
        let path = scratch.path().join(name);
        fs::create_dir_all(path.join("sub")).expect("the scratch root is writable");
        for master in ["master", "sub/master"] {
            fs::copy(fixtures.join(fixture), path.join(master)).expect("the fixture is copied");
        }
        let root = LocalRoot::new(&path).expect("the scratch root opens");
        (name.to_owned(), SourceRoot::Local(root))
    });
    let named = Arc::new(App {
        roots: Roots::Named(roots.into()),
        ..unshared_app().expect("the fixture root opens")
    });
    let fixture_app = app().expect("the fixture root opens");
    for (identifier, fixture) in [
        ("a%2Fmaster", "rgb_plain.png"),
        ("b%2Fmaster", "rgb_pyramid.tif"),
        ("b%2Fsub%2Fmaster", "rgb_pyramid.tif"),
    ] {
        let info = get(&named, &format!("/iiif/3/{identifier}/info.json"))
            .await
            .expect("a valid request");
        assert_eq!(info.status(), StatusCode::OK, "{identifier}");
        let document: Value =
            serde_json::from_slice(&body_of(info).await).expect("info.json is JSON");
        assert_eq!(
            document.get("id"),
            Some(&json!(format!(
                "https://images.example.org/iiif/3/{identifier}"
            )))
        );
        let image = "full/64,/0/default.png";
        let served = get(&named, &format!("/iiif/3/{identifier}/{image}"))
            .await
            .expect("a valid request");
        assert_eq!(served.status(), StatusCode::OK, "{identifier}");
        let expected = get(&fixture_app, &format!("/iiif/3/{fixture}/{image}"))
            .await
            .expect("a valid request");
        // Not `assert_eq!`: a failure would print two whole images.
        assert!(
            body_of(served).await == body_of(expected).await,
            "{identifier} is not {fixture}"
        );
    }
    for identifier in ["master", "c%2Fmaster", "a", "sub%2Fmaster"] {
        for rest in ["info.json", "full/64,/0/default.png"] {
            let missing = get(&named, &format!("/iiif/3/{identifier}/{rest}"))
                .await
                .expect("a valid request");
            assert_eq!(missing.status(), StatusCode::NOT_FOUND, "{identifier}");
            assert_eq!(body_of(missing).await, "unknown identifier\n");
        }
    }
}

/// A root in a directory of its own, and the application that serves it.
///
/// # Errors
///
/// The directory cannot be made, or the fixture directory is missing.
fn scratch_app() -> io::Result<(TempDir, Arc<App>)> {
    let scratch = TempDir::new()?;
    let app = App {
        roots: Roots::One(SourceRoot::Local(LocalRoot::new(scratch.path())?)),
        ..unshared_app()?
    };
    Ok((scratch, Arc::new(app)))
}

#[tokio::test]
async fn a_page_is_named_by_its_file_and_its_number() {
    let app = app().expect("the fixture root opens");
    let first_page: [(u32, u32); 3] = [(96, 64), (192, 128), (384, 256)];
    let mut pictures = Vec::new();
    for (identifier, sizes) in [
        ("two_pages.tif", first_page),
        ("two_pages.tif%2F1", first_page),
        ("two_pages.tif%2F2", [(64, 80), (128, 160), (256, 320)]),
    ] {
        let info = get(&app, &format!("/iiif/3/{identifier}/info.json"))
            .await
            .expect("a valid request");
        assert_eq!(info.status(), StatusCode::OK, "{identifier}");
        let document: Value =
            serde_json::from_slice(&body_of(info).await).expect("info.json is JSON");
        let [_, _, (width, height)] = sizes;
        let listed = sizes.map(|(across, down)| json!({ "width": across, "height": down }));
        for (property, expected) in [
            (
                "id",
                json!(format!("https://images.example.org/iiif/3/{identifier}")),
            ),
            ("width", json!(width)),
            ("height", json!(height)),
            ("sizes", json!(listed)),
        ] {
            assert_eq!(document.get(property), Some(&expected), "{identifier}");
        }
        let image = get(
            &app,
            &format!("/iiif/3/{identifier}/full/max/0/default.png"),
        )
        .await
        .expect("a valid request");
        assert_eq!(image.status(), StatusCode::OK, "{identifier}");
        let tag = header(&image, "etag").expect("a tag").to_owned();
        pictures.push((tag, body_of(image).await));
    }
    let [file, first, second] = <[_; 3]>::try_from(pictures).expect("three pictures");
    // Not `assert_eq!`: a failure would print two whole images.
    assert!(file.1 == first.1, "the file is not its first page");
    assert!(first.1 != second.1, "the pages are one");
    let tags = BTreeSet::from([file.0, first.0, second.0]);
    assert_eq!(tags.len(), 3, "a tag is of the identifier");
}

#[tokio::test]
async fn an_identifier_of_no_page_is_a_404() {
    let app = app().expect("the fixture root opens");
    for identifier in [
        // Past the last.
        "two_pages.tif%2F3",
        // Not how a number is written.
        "two_pages.tif%2F0",
        "two_pages.tif%2F02",
        // One picture has one identifier.
        "rgb_pyramid.tif%2F1",
        "rgb_plain.png%2F1",
        // A page of no file, and of a page.
        "missing.tif%2F2",
        "two_pages.tif%2F1%2F1",
    ] {
        for rest in ["info.json", "full/max/0/default.png"] {
            // `*` asks for whatever there is, and there is nothing.
            for held in [None, Some("*")] {
                let request = Request::get(format!("/iiif/3/{identifier}/{rest}"));
                let asked = match held {
                    Some(tag) => request.header("if-none-match", tag),
                    None => request,
                };
                let response = send(&app, asked).await.expect("a valid request");
                assert_eq!(
                    response.status(),
                    StatusCode::NOT_FOUND,
                    "{identifier}/{rest}, {held:?}"
                );
                assert_eq!(body_of(response).await, "unknown identifier\n");
            }
        }
    }
}

/// What is changed of a file: bytes it has, and those that are there after. They
/// are as many.
type Edit = (&'static [u8], &'static [u8]);

/// The fixture `two_pages.tif` with its first image made one that is not read,
/// by edits of its first directory: an image in neither strips nor tiles, as an
/// old-style JPEG may be, one of an unknown colour, and one whose samples are
/// not all as deep.
const UNREAD_FIRST: [&[Edit]; 3] = [
    &[
        // Compression, 8 made 6.
        (
            b"\x03\x01\x03\0\x01\0\0\0\x08\0",
            b"\x03\x01\x03\0\x01\0\0\0\x06\0",
        ),
        // The places of the six tiles and their lengths made tags 513 and 514.
        (b"\x44\x01\x04\0\x06\0\0\0", b"\x01\x02\x04\0\x01\0\0\0"),
        (b"\x45\x01\x04\0\x06\0\0\0", b"\x02\x02\x04\0\x01\0\0\0"),
    ],
    // The colour, 2 made 999.
    &[(
        b"\x06\x01\x03\0\x01\0\0\0\x02\0",
        b"\x06\x01\x03\0\x01\0\0\0\xE7\x03",
    )],
    // The place of the three depths made 0x24BE, the end of the file, where
    // [`with_an_unread_first`] writes others.
    &[(
        b"\x02\x01\x03\0\x03\0\0\0\x48\x0D",
        b"\x02\x01\x03\0\x03\0\0\0\xBE\x24",
    )],
];

/// The fixture `two_pages.tif` after these `edits`, each made where its bytes are
/// first.
///
/// # Errors
///
/// The fixture cannot be read, or lacks bytes that are to be changed.
fn with_an_unread_first(edits: &[Edit]) -> io::Result<Vec<u8>> {
    let mut file = fs::read(repository("tests/fixtures/two_pages.tif"))?;
    for (before, after) in edits {
        let at = file
            .windows(before.len())
            .position(|window| window == *before)
            .ok_or_else(|| io::Error::other("the fixture has other bytes"))?;
        file.splice(at..at.saturating_add(before.len()), after.iter().copied());
    }
    // Where the last edit says that they are.
    file.resize(0x24BE, 0);
    file.extend([8, 0, 8, 0, 16, 0]);
    Ok(file)
}

#[tokio::test]
async fn a_first_image_that_is_not_read_keeps_no_other_page_from_being_served() {
    for edits in UNREAD_FIRST {
        let (scratch, app) = scratch_app().expect("the scratch root opens");
        let path = scratch.path().join("scan.tif");
        let file = with_an_unread_first(edits).expect("the fixture is changed");
        fs::write(path, file).expect("the file is written");
        for (identifier, status) in [
            ("scan.tif", StatusCode::INTERNAL_SERVER_ERROR),
            ("scan.tif%2F1", StatusCode::INTERNAL_SERVER_ERROR),
            ("scan.tif%2F2", StatusCode::OK),
            ("scan.tif%2F3", StatusCode::NOT_FOUND),
        ] {
            for rest in ["info.json", "full/max/0/default.png"] {
                let answer = get(&app, &format!("/iiif/3/{identifier}/{rest}"))
                    .await
                    .expect("a valid request");
                assert_eq!(answer.status(), status, "{identifier}/{rest}, {edits:?}");
            }
        }
    }
}

#[tokio::test]
async fn a_page_a_client_holds_is_a_304() {
    let app = app().expect("the fixture root opens");
    for rest in ["info.json", "full/max/0/default.png"] {
        let path = format!("/iiif/3/two_pages.tif%2F2/{rest}");
        let first = get(&app, &path).await.expect("a valid request");
        let tag = header(&first, "etag").expect("a tag");
        for held in [tag, "*"] {
            let again = send(&app, Request::get(&path).header("if-none-match", held))
                .await
                .expect("a valid request");
            assert_eq!(again.status(), StatusCode::NOT_MODIFIED, "{rest}, {held}");
        }
    }
}

#[tokio::test]
async fn a_file_named_as_a_page_is_that_file() {
    let (scratch, app) = scratch_app().expect("the scratch root opens");
    let fixtures = repository("tests/fixtures");
    let directory = scratch.path().join("a.tif");
    fs::create_dir_all(&directory).expect("the scratch root is writable");
    fs::copy(fixtures.join("rgb_plain.png"), directory.join("2")).expect("the fixture is copied");
    for (identifier, status) in [
        ("a.tif%2F2", StatusCode::OK),
        // Its last segment is a number too, and it has one page.
        ("a.tif%2F2%2F1", StatusCode::NOT_FOUND),
        // What comes before is a directory.
        ("a.tif%2F1", StatusCode::NOT_FOUND),
    ] {
        let info = get(&app, &format!("/iiif/3/{identifier}/info.json"))
            .await
            .expect("a valid request");
        assert_eq!(info.status(), status, "{identifier}");
        if status == StatusCode::OK {
            let document: Value =
                serde_json::from_slice(&body_of(info).await).expect("info.json is JSON");
            assert_eq!(document.get("width"), Some(&json!(512_u32)));
        }
    }
}

#[tokio::test]
async fn a_page_is_found_in_a_named_root() {
    let root = fixture_root().expect("the fixture root opens");
    let app = Arc::new(App {
        roots: Roots::Named([("scans".to_owned(), root)].into()),
        ..unshared_app().expect("the fixture root opens")
    });
    for (identifier, status) in [
        ("scans%2Ftwo_pages.tif%2F2", StatusCode::OK),
        // The name of a root is no file, and has no page.
        ("scans%2F2", StatusCode::NOT_FOUND),
    ] {
        let info = get(&app, &format!("/iiif/3/{identifier}/info.json"))
            .await
            .expect("a valid request");
        assert_eq!(info.status(), status, "{identifier}");
    }
}

#[tokio::test]
async fn an_info_json_decodes_no_plain_master() {
    let app = app().expect("the fixture root opens");
    // The header of each is whole, and its image data is cut off.
    for (name, width) in [("cut_rgb.png", 512_u32), ("cut_lossless_gray.jpg", 16)] {
        let info = get(&app, &format!("/iiif/3/{name}/info.json"))
            .await
            .expect("a valid request");
        assert_eq!(info.status(), StatusCode::OK, "{name}");
        let document: Value =
            serde_json::from_slice(&body_of(info).await).expect("info.json is JSON");
        assert_eq!(document.get("width"), Some(&json!(width)), "{name}");
        let image = get(&app, &format!("/iiif/3/{name}/full/max/0/default.jpg"))
            .await
            .expect("a valid request");
        assert_eq!(image.status(), StatusCode::INTERNAL_SERVER_ERROR, "{name}");
    }
}

/// What a request answers: its identifier, the status and the body.
type Answer = (String, StatusCode, Bytes);

/// The answer to `name` where it names no image.
fn unknown(name: &str) -> Answer {
    (
        name.to_owned(),
        StatusCode::NOT_FOUND,
        "unknown identifier\n".into(),
    )
}

/// The answers to `names`, asked of the root at `path`.
///
/// The requests are answered on a thread of their own: one that blocks its
/// runtime would stop a timer there too.
///
/// # Errors
///
/// The root does not open, a request is not valid, or the answers are not
/// all there in time.
fn answers(path: &Path, names: &[&str]) -> Result<Vec<Answer>, Box<dyn Error>> {
    let app = Arc::new(App {
        roots: Roots::One(SourceRoot::Local(LocalRoot::new(path)?)),
        ..unshared_app()?
    });
    let runtime = runtime::Builder::new_current_thread().build()?;
    let asked: Vec<_> = names.iter().map(|&name| name.to_owned()).collect();
    let (sender, answered) = mpsc::channel();
    thread::spawn(move || {
        sender.send(runtime.block_on(async {
            let mut received = Vec::new();
            for name in asked {
                let response = get(&app, &format!("/iiif/3/{name}/info.json")).await?;
                received.push((name, response.status(), body_of(response).await));
            }
            Ok::<_, HttpError>(received)
        }))
    });
    Ok(answered.recv_timeout(Duration::from_secs(5))??)
}

#[test]
fn a_name_that_is_no_image_file_answers_404() {
    let root = TempDir::new().expect("a scratch root");
    let path = root.path();
    fs::create_dir_all(path.join("directory")).expect("the directory is made");
    fs::write(path.join("master.tif"), "a file").expect("the file is written");
    link("there", &path.join("here")).expect("the link is made");
    link("here", &path.join("there")).expect("the link is made");
    let too_long = "a".repeat(300);
    let names = ["directory", "master.tif%2Fx", &too_long, "here"];
    assert_eq!(
        answers(path, &names).expect("answered in time"),
        names.map(unknown)
    );
}

/// Windows has neither in a directory.
#[cfg(unix)]
#[test]
fn a_pipe_and_a_socket_answer_404() {
    let root = TempDir::new().expect("a scratch root");
    let path = root.path();
    let made = output(Command::new("mkfifo").arg(path.join("pipe"))).expect("mkfifo runs");
    assert!(made.status.success(), "{made:?}");
    let _listener = UnixListener::bind(path.join("socket")).expect("the socket is bound");
    let names = ["pipe", "socket"];
    assert_eq!(
        answers(path, &names).expect("answered in time"),
        names.map(unknown)
    );
}

#[tokio::test]
async fn the_gauges_split_admitted_requests_by_worker() {
    // Four workers and a queue of four: five requests admitted, three of
    // them decoding, leave two waiting.
    let app = app().expect("the fixture root opens");
    let _admitted = app.admission.acquire_many(5).await.expect("an open pool");
    let _decoding = app
        .decode_permits
        .acquire_many(3)
        .await
        .expect("an open pool");
    let response = get(&app, "/metrics").await.expect("a valid request");
    let body = body_of(response).await;
    let text = str::from_utf8(&body).expect("metrics are text");
    assert!(
        text.contains("\niiif_decode_in_flight 3\n") && text.contains("\niiif_decode_queued 2\n"),
        "{text}"
    );
}

#[tokio::test]
async fn metrics_render_the_frozen_set() {
    let app = app().expect("the fixture root opens");
    // Generate one of each family.
    drop(
        get(&app, "/iiif/3/rgb_pyramid.tif/info.json")
            .await
            .expect("a valid request"),
    );
    drop(
        get(&app, "/iiif/3/rgb_pyramid.tif/full/64,/0/default.jpg")
            .await
            .expect("a valid request"),
    );
    let response = get(&app, "/metrics").await.expect("a valid request");
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_of(response).await;
    let text = str::from_utf8(&body).expect("metrics are text");
    assert!(
        text.contains("iiif_requests_total{family=\"info\"} 1"),
        "{text}"
    );
    assert!(text.contains("iiif_requests_total{family=\"image\"} 1"));
    assert!(text.contains("iiif_responses_total{class=\"2xx\"} 2"));
    assert!(text.contains("iiif_request_duration_seconds_count 2"));
    assert!(text.contains("iiif_decode_in_flight 0"));
    assert!(text.contains("iiif_overload_total 0"));
}
