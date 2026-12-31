// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The HTTP application: routing (the IIIF grammar *is* the router),
//! spec-mandated response semantics, CORS, content negotiation, and
//! backpressure.
//!
//! Pure request→response logic; `main.rs` owns sockets and runtime.

extern crate alloc;

use alloc::{collections::BTreeMap, sync::Arc};
use core::{
    fmt::{self, Display},
    hash::{Hash as _, Hasher as _},
    num::{NonZero, NonZeroU32},
    time::Duration,
};
use std::{
    collections::hash_map::DefaultHasher,
    io::{Read, Seek},
    time::Instant,
};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{
    Method, Request, Response, StatusCode, Version as HttpVersion,
    header::{
        ACCEPT, ALLOW, CACHE_CONTROL, CONTENT_TYPE, ETAG, HeaderName, HeaderValue, IF_NONE_MATCH,
        LINK, LOCATION, RETRY_AFTER, VARY,
    },
    http::{
        Result as HttpResult,
        response::Builder,
        uri::{Authority, Scheme},
    },
};
use iiif_core::{
    codec::{CodecError, Master, open_master, open_page},
    colour::Engine,
    encode::{EncodeError, JpegQuality},
    eval::{EvalError, evaluate},
    grammar::{Component, ImageRequest, ParseError},
    ident::{Identifier, decode_segment},
    info::{self, Capabilities, Info, Limits, profile_uri},
    pipeline::{self, PipelineError},
    source::SourceError,
    v2,
};
use iiif_sources::{LocalFile, LocalRoot, ObjectMaster, ObjectRoot};
use tokio::{sync::Semaphore, task};

use crate::{
    cli::PublicBase,
    metrics::{Family, Metrics},
    pool::Pool,
};

/// JSON-LD media type with the required profile parameter.
const LD_JSON: &str = "application/ld+json;profile=\"http://iiif.io/api/image/3/context.json\"";
/// The `Content-Type` a v2.1 info.json is served with.
const LD_JSON_V2: &str = "application/ld+json;profile=\"http://iiif.io/api/image/2/context.json\"";

/// The request header every info.json is negotiated on.
const NEGOTIATED: &str = "Accept";

/// The request headers an info.json depends on where its base comes from the
/// request. Each is named whichever of them gave it: one that is absent has
/// decided too, by leaving it to the next (RFC 9110, section 12.5.5).
const NEGOTIATED_AND_ADDRESSED: &str =
    "Accept, Forwarded, X-Forwarded-Proto, X-Forwarded-Host, Host";

/// The methods this server answers, on every path.
pub const METHODS: [Method; 3] = [Method::GET, Method::HEAD, Method::OPTIONS];

/// [`METHODS`], as a 405 and a preflight name them.
fn allowed_methods() -> String {
    METHODS.each_ref().map(Method::as_str).join(", ")
}

/// Declare [`Refusal`] from one table, so that there is no kind without its
/// name, its status and its place in [`Refusal::ALL`].
macro_rules! refusals {
    ($($(#[$doc:meta])* $variant:ident = $kind:literal, $status:ident;)+) => {
        /// A kind of refusal: what a client is told by the status, and, beside
        /// the words of the answer, all that holds from one release to the
        /// next.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[non_exhaustive]
        pub enum Refusal {
            $($(#[$doc])* $variant,)+
        }

        impl Refusal {
            /// Every kind there is.
            pub const ALL: &[Self] = &[$(Self::$variant,)+];

            /// The name of the kind.
            #[must_use]
            #[inline]
            pub const fn kind(self) -> &'static str {
                match self {
                    $(Self::$variant => $kind,)+
                }
            }

            /// The status it is answered with.
            #[must_use]
            #[inline]
            pub const fn status(self) -> StatusCode {
                match self {
                    $(Self::$variant => StatusCode::$status,)+
                }
            }
        }
    };
}

refusals! {
    /// The request breaks the rule on `Host`.
    Host = "host", BAD_REQUEST;
    /// The request gives no address to build the document's from, or one that
    /// is none.
    Address = "address", BAD_REQUEST;
    /// The method is none of [`METHODS`].
    Method = "method", METHOD_NOT_ALLOWED;
    /// The path is that of no [`Resource`].
    Resource = "resource", NOT_FOUND;
    /// The identifier names no master, or no page of one.
    Identifier = "identifier", NOT_FOUND;
    /// What follows the identifier has not the four parts of an image request.
    Path = "path", BAD_REQUEST;
    /// The region is none, or has no pixels.
    Region = "region", BAD_REQUEST;
    /// The size is none, or has no pixels.
    Size = "size", BAD_REQUEST;
    /// The rotation is none.
    Rotation = "rotation", BAD_REQUEST;
    /// The quality is none that there is.
    Quality = "quality", BAD_REQUEST;
    /// The format is none that there is.
    Format = "format", BAD_REQUEST;
    /// The region is outside this image.
    RegionOutOfBounds = "region-out-of-bounds", BAD_REQUEST;
    /// The size is past that of the region, and no `^` asks for that.
    UpscaleWithoutFlag = "upscale-without-flag", BAD_REQUEST;
    /// The size comes to less than a pixel of this region.
    BelowOnePixel = "size-below-one-pixel", BAD_REQUEST;
    /// The size is past the published limits.
    ExceedsLimits = "size-past-limits", BAD_REQUEST;
    /// The output is larger than its format can hold.
    OutputPastFormat = "output-past-format", BAD_REQUEST;
    /// The master is sound, and would take more than the ceiling on a decode.
    MasterPastCeiling = "master-past-ceiling", FORBIDDEN;
    /// The master is of a kind, or has a feature, that is not served.
    MasterUnsupported = "master-unsupported", INTERNAL_SERVER_ERROR;
    /// The master is malformed.
    MasterCorrupt = "master-corrupt", INTERNAL_SERVER_ERROR;
    /// What holds the master cannot be read.
    Source = "source", INTERNAL_SERVER_ERROR;
    /// The server failed at its own work.
    Failure = "failure", INTERNAL_SERVER_ERROR;
    /// As many requests wait as may.
    Overload = "overload", SERVICE_UNAVAILABLE;
}

/// One document, by everything its bytes depend on beside the binary.
///
/// Its hash is its tag, so an input the bytes gain is a field here.
#[derive(Hash)]
enum Document<'request> {
    /// An info.json.
    Info(InfoInputs<'request>),
    /// An image.
    Image(ImageInputs<'request>),
}

/// What the bytes of an info.json depend on.
#[derive(Hash)]
struct InfoInputs<'request> {
    /// The decoded identifier.
    identifier: &'request str,
    /// The (mtime seconds, byte length) pair of the master.
    source_version: (u64, u64),
    /// The API version it is written for.
    version: Version,
    /// The media type it is served as.
    media_type: MediaType,
    /// The published limits.
    limits: Limits,
    /// The base URI its `id` is built from.
    base: &'request str,
}

/// What the bytes of an image depend on.
#[derive(Hash)]
struct ImageInputs<'request> {
    /// The decoded identifier.
    identifier: &'request str,
    /// The (mtime seconds, byte length) pair of the master.
    source_version: (u64, u64),
    /// The canonical path, the same for every spelling of a request.
    canonical_path: &'request str,
    /// The output width, which the path of `max` does not hold.
    width: u32,
    /// The output height, which the path of `max` does not hold.
    height: u32,
    /// The JPEG quality, for a format whose bytes depend on it.
    jpeg_quality: Option<JpegQuality>,
}

/// The M5 `ETag` definition.
///
/// A hash of the document's inputs and the binary version. Cheap,
/// correct, no state. Two `DefaultHasher` passes with domain separation
/// give 128 bits against accidental collision; `DefaultHasher::new()` is
/// deterministic across runs of the same binary, and the binary version
/// is part of the input.
fn etag_for(document: &Document<'_>) -> String {
    let mut halves = [0_u64; 2];
    for (domain, half) in halves.iter_mut().enumerate() {
        let mut hasher = DefaultHasher::new();
        domain.hash(&mut hasher);
        document.hash(&mut hasher);
        crate::VERSION.hash(&mut hasher);
        *half = hasher.finish();
    }
    format!("\"{:016x}{:016x}\"", halves[0], halves[1])
}

/// The validator headers of one document: the whole of its 304, and the
/// part of its 200 that the 304 repeats.
struct Validators {
    /// The strong tag.
    etag: String,
    /// How long a cache may keep the document before it asks again.
    max_age: Duration,
    /// The request headers the document's bytes depend on, if any.
    vary: Option<&'static str>,
}

impl Validators {
    /// The validators of one document that a cache may keep for `max_age`,
    /// whose bytes `vary` with these headers of the request.
    fn of(document: &Document<'_>, max_age: Duration, vary: Option<&'static str>) -> Self {
        Self {
            etag: etag_for(document),
            max_age,
            vary,
        }
    }

    /// True when an `If-None-Match` value names this tag (or is `*`).
    fn named_by(&self, candidates: &str) -> bool {
        candidates == "*"
            || candidates
                .split(',')
                .any(|candidate| candidate.trim().trim_start_matches("W/") == self.etag)
    }

    /// An answer that carries these headers.
    fn answer(&self, status: StatusCode) -> Builder {
        let answer = Response::builder()
            .status(status)
            .header(ETAG, &self.etag)
            .header(
                CACHE_CONTROL,
                format!("public, max-age={}", self.max_age.as_secs()),
            );
        varying(answer, self.vary)
    }

    /// The 304 of a client that holds the document already.
    fn not_modified(&self) -> Response<Full<Bytes>> {
        built(
            self.answer(StatusCode::NOT_MODIFIED)
                .body(Full::new(Bytes::new())),
        )
    }

    /// The 200 that serves the document.
    fn ok(&self, content_type: &str, link: &str, body: Bytes) -> Response<Full<Bytes>> {
        built(
            self.answer(StatusCode::OK)
                .header(CONTENT_TYPE, content_type)
                .header(LINK, link)
                .body(Full::new(body)),
        )
    }
}

/// A media type an info.json is served as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum MediaType {
    /// `application/json`.
    Json,
    /// `application/ld+json`.
    JsonLd,
}

impl MediaType {
    /// The media ranges that reach this type, the closest first.
    const fn ranges(self) -> [&'static str; 3] {
        let exact = match self {
            Self::Json => "application/json",
            Self::JsonLd => "application/ld+json",
        };
        [exact, "application/*", "*/*"]
    }
}

/// A list-valued header of the request, its lines joined into the one list
/// they stand for; empty where there is none.
fn list_of<B>(req: &Request<B>, name: &HeaderName) -> String {
    let lines: Vec<&str> = req
        .headers()
        .get_all(name)
        .iter()
        .filter_map(|line| line.to_str().ok())
        .collect();
    lines.join(",")
}

/// The parts of a header value between the separators that stand outside a
/// quoted string.
fn split_unquoted(value: &str, separator: char) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    let mut escaped = false;
    value.split(move |character| {
        if escaped {
            escaped = false;
        } else if character == '"' {
            quoted = !quoted;
        } else {
            escaped = quoted && character == '\\';
        }
        character == separator && !quoted
    })
}

/// The lines of a header, which a request may have none of.
///
/// # Errors
///
/// One of them is not text; the message names the header.
fn lines_of<'request, B>(
    req: &'request Request<B>,
    name: &str,
) -> Result<Vec<&'request str>, String> {
    req.headers()
        .get_all(name)
        .iter()
        .map(|line| line.to_str().map_err(|err| format!("{name}: {err}")))
        .collect()
}

/// The first member of a list-valued header, where it has one: what the proxy
/// nearest the client says.
///
/// # Errors
///
/// As [`lines_of`].
fn first_of<B>(req: &Request<B>, name: &str) -> Result<Option<String>, String> {
    let list = lines_of(req, name)?.join(",");
    Ok(split_unquoted(&list, ',')
        .map(str::trim)
        .find(|member| !member.is_empty())
        .map(str::to_owned))
}

/// The parameter `name` of an element of `Forwarded`, out of the quotes it may
/// stand in (RFC 7239, section 4).
fn parameter(element: &str, name: &str) -> Option<String> {
    let (_, value) = split_unquoted(element, ';')
        .filter_map(|pair| pair.split_once('='))
        .find(|(given, _)| given.trim().eq_ignore_ascii_case(name))?;
    let text = value.trim();
    let Some(quoted) = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return Some(text.to_owned());
    };
    let mut escapes = false;
    let unescaped = quoted.chars().filter(|&character| {
        escapes = character == '\\' && !escapes;
        !escapes
    });
    Some(unescaped.collect())
}

/// The scheme the header `name` gives.
///
/// # Errors
///
/// It is neither `http` nor `https`; the message names the header.
fn scheme_of(name: &str, text: &str) -> Result<Scheme, String> {
    [Scheme::HTTP, Scheme::HTTPS]
        .into_iter()
        .find(|scheme| scheme.as_str().eq_ignore_ascii_case(text))
        .ok_or_else(|| format!("{name} needs http or https"))
}

/// The host the header `name` gives, with a port or without.
///
/// # Errors
///
/// It is not one; the message names the header.
fn host_of(name: &str, text: &str) -> Result<Authority, String> {
    let is_port = |rest: &str| {
        rest.strip_prefix(':')
            .is_some_and(|digits| digits.bytes().all(|digit| digit.is_ascii_digit()))
    };
    text.parse::<Authority>()
        .ok()
        .filter(|given| {
            // A user before the host is no part of it, and stands first.
            !given.host().is_empty()
                && given
                    .as_str()
                    .strip_prefix(given.host())
                    .is_some_and(|rest| rest.is_empty() || is_port(rest))
        })
        .ok_or_else(|| format!("{name} needs a host, with a port or without"))
}

/// The host a request itself names: its target's, where that is an absolute
/// address, and otherwise that of `Host`. An empty `Host` names none.
///
/// # Errors
///
/// The request breaks the rule on `Host`, whichever of them names the host
/// (RFC 9112, section 3.2): an HTTP/1.1 request has one, and none has more
/// than one, or one that is no host. The message names the header.
fn host_named_by<B>(req: &Request<B>) -> Result<Option<Authority>, String> {
    let sent = match lines_of(req, "Host")?.as_slice() {
        [] if req.version() == HttpVersion::HTTP_11 => {
            return Err("an HTTP/1.1 request needs a Host header".to_owned());
        }
        [] | [""] => None,
        [text] => Some(host_of("Host", text)?),
        _ => return Err("Host is given more than once".to_owned()),
    };
    if let Some(target) = req.uri().authority() {
        return host_of("the request target", target.as_str()).map(Some);
    }
    Ok(sent)
}

/// The address a request says it was sent to: by `Forwarded`, or by
/// `X-Forwarded-Proto` and `X-Forwarded-Host`, or by `http` and the host it
/// `named` itself, each of scheme and host by the first of them that gives it.
///
/// # Errors
///
/// Nothing gives a host, or a header gives no scheme or no host; the message
/// names the header.
fn address_of<B>(req: &Request<B>, named: Option<Authority>) -> Result<PublicBase, String> {
    let forwarded = first_of(req, "Forwarded")?;
    let given = |of_forwarded, header| {
        let first = forwarded
            .as_deref()
            .and_then(|element| parameter(element, of_forwarded))
            .map(|value| ("Forwarded", value));
        match first {
            Some(_) => Ok(first),
            None => first_of(req, header).map(|member| member.map(|value| (header, value))),
        }
    };
    let scheme = match given("proto", "X-Forwarded-Proto")? {
        Some((name, text)) => scheme_of(name, &text)?,
        None => Scheme::HTTP,
    };
    let host = match given("host", "X-Forwarded-Host")? {
        Some((name, text)) => host_of(name, &text)?,
        None => named.ok_or(
            "no Host was sent, or an empty one, and the server was started without --public-base",
        )?,
    };
    Ok(PublicBase::from_parts(&scheme, &host))
}

/// A weight in thousandths, where it is written as RFC 9110 section 12.4.2
/// has it: 0 to 1, with at most three decimals.
fn thousandths(weight: &str) -> Option<u16> {
    let (whole, decimals) = weight.split_once('.').unwrap_or((weight, ""));
    if decimals.len() > 3 || !decimals.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let fraction = format!("{decimals:0<3}").parse().ok()?;
    match (whole, fraction) {
        ("0", _) => Some(fraction),
        ("1", 0) => Some(1000),
        _ => None,
    }
}

/// One member of an `Accept` header: its media range and its weight, which
/// is 1 where it gives none. A malformed weight drops the member.
fn accepted(member: &str) -> Option<(&str, u16)> {
    let mut parts = split_unquoted(member, ';').map(str::trim);
    let range = parts.next()?;
    let weight = parts
        .map(|parameter| parameter.split_once('=').unwrap_or((parameter, "")))
        .find(|(name, _)| name.eq_ignore_ascii_case("q"))
        .map_or(Some(1000), |(_, value)| thousandths(value))?;
    Some((range, weight))
}

/// The type to answer an `Accept` header with: the preferred one, unless
/// the other is wanted more.
fn negotiated(accept: &str, preferred: MediaType, other: MediaType) -> MediaType {
    let members: Vec<(&str, u16)> = split_unquoted(accept, ',').filter_map(accepted).collect();
    // The closest range that is present gives the weight; a type no range
    // reaches is not wanted at all.
    let wanted = |offer: MediaType| {
        offer
            .ranges()
            .into_iter()
            .find_map(|reaching| {
                members
                    .iter()
                    .filter(|(range, _)| range.eq_ignore_ascii_case(reaching))
                    .map(|(_, weight)| *weight)
                    .max()
            })
            .unwrap_or(0)
    };
    if wanted(other) > wanted(preferred) {
        other
    } else {
        preferred
    }
}

/// Whether a worker is free beside those already decoding.
///
/// A decode that finds one may use its codec's own threads; on a full
/// pool those threads would only contend with the other workers.
fn worker_is_free(decode_permits: &Semaphore) -> bool {
    decode_permits.available_permits() > 0
}

/// An `answer` that varies with these headers of the request, if with any.
fn varying(answer: Builder, headers: Option<&'static str>) -> Builder {
    match headers {
        Some(names) => answer.header(VARY, names),
        None => answer,
    }
}

/// Finish a response builder whose inputs are statically valid.
///
/// The builder
/// only errors on malformed status codes or header values; every call site
/// passes constants or already-validated strings, so the fallback exists
/// purely to keep the server panic-free if that invariant ever breaks.
fn built(res: HttpResult<Response<Full<Bytes>>>) -> Response<Full<Bytes>> {
    res.unwrap_or_else(|_| {
        let mut fallback = Response::new(Full::new(Bytes::new()));
        *fallback.status_mut() = Refusal::Failure.status();
        fallback
    })
}

/// Which API family a request addresses. Both mount over the same engine
/// (design spec: the v2.1 endpoint is a translation layer, M3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Version {
    /// Image API 2.1.
    V2,
    /// Image API 3.0.
    V3,
}

impl Version {
    /// Every version there is.
    pub const ALL: [Self; 2] = [Self::V2, Self::V3];

    /// The version as the specification numbers it.
    #[must_use]
    #[inline]
    pub const fn number(self) -> &'static str {
        match self {
            Self::V2 => "2.1",
            Self::V3 => "3.0",
        }
    }

    /// What this version's info.json says of the server, whatever the image.
    #[must_use]
    #[inline]
    pub fn capabilities(self) -> Capabilities {
        match self {
            Self::V2 => v2::capabilities(),
            Self::V3 => info::capabilities(),
        }
    }

    /// The `Link` to the document of this version's compliance level, which
    /// every image and info.json is sent with (the optional feature
    /// `profileLinkHeader`).
    fn profile_link(self) -> String {
        let major = match self {
            Self::V2 => "2",
            Self::V3 => "3",
        };
        format!("<{}>;rel=\"profile\"", profile_uri(major))
    }

    /// The type this version's info.json is served as.
    ///
    /// Image API 3.0 section 5.1 makes JSON-LD the default; 2.1 section 5.1
    /// gives it only to a client that asks for it.
    fn media_type(self, accept: &str) -> MediaType {
        match self {
            Self::V2 => negotiated(accept, MediaType::Json, MediaType::JsonLd),
            Self::V3 => negotiated(accept, MediaType::JsonLd, MediaType::Json),
        }
    }

    /// The `Content-Type` of this version's info.json in a media type.
    const fn content_type(self, media_type: MediaType) -> &'static str {
        match (self, media_type) {
            (_, MediaType::Json) => "application/json",
            (Self::V2, MediaType::JsonLd) => LD_JSON_V2,
            (Self::V3, MediaType::JsonLd) => LD_JSON,
        }
    }
}

/// What a pattern of [`Resource::pattern`] has where the identifier stands.
const IDENTIFIER: &str = "{identifier}";

/// A resource of the server, which its path names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Resource {
    /// Whether the server answers.
    Health,
    /// The metrics.
    Metrics,
    /// The base URI of an image, which leads to its info.json.
    Base(Version),
    /// An info.json.
    InfoJson(Version),
    /// An image.
    Image(Version),
}

impl Resource {
    /// Every resource there is. One that is not here is not routed.
    pub const ALL: [Self; 8] = [
        Self::Health,
        Self::Metrics,
        Self::Base(Version::V2),
        Self::InfoJson(Version::V2),
        Self::Image(Version::V2),
        Self::Base(Version::V3),
        Self::InfoJson(Version::V3),
        Self::Image(Version::V3),
    ];

    /// The pattern of its path. A segment in braces is any one segment.
    #[must_use]
    #[inline]
    pub const fn pattern(self) -> &'static str {
        match self {
            Self::Health => "/healthz",
            Self::Metrics => "/metrics",
            Self::Base(Version::V2) => "/iiif/2/{identifier}",
            Self::InfoJson(Version::V2) => "/iiif/2/{identifier}/info.json",
            Self::Image(Version::V2) => {
                "/iiif/2/{identifier}/{region}/{size}/{rotation}/{quality}.{format}"
            }
            Self::Base(Version::V3) => "/iiif/3/{identifier}",
            Self::InfoJson(Version::V3) => "/iiif/3/{identifier}/info.json",
            Self::Image(Version::V3) => {
                "/iiif/3/{identifier}/{region}/{size}/{rotation}/{quality}.{format}"
            }
        }
    }

    /// What `path` has of this resource, where it is one of its paths: the
    /// percent-encoded identifier, and what follows the slash after it. Each
    /// is empty where the pattern has none.
    ///
    /// The server's own names, those before the identifier among them, are
    /// matched as they are sent: a proxy that refuses `/metrics` by the path
    /// is not passed by another spelling. What follows them is the Image
    /// API's, and is percent-decoded by whoever reads it.
    fn read(self, path: &str) -> Option<(&str, &str)> {
        let Some((prefix, shape)) = self.pattern().split_once(IDENTIFIER) else {
            return (path == self.pattern()).then_some(("", ""));
        };
        let named = path.strip_prefix(prefix)?;
        match (shape.strip_prefix('/'), named.split_once('/')) {
            (None, None) if !named.is_empty() => Some((named, "")),
            (Some(expected), Some((identifier, rest))) if has_shape(rest, expected) => {
                Some((identifier, rest))
            }
            _ => None,
        }
    }
}

/// Whether `rest` has the segments of `shape`: as many, and each that is not
/// in braces the same once it is percent-decoded.
///
/// An identifier with a raw slash has a segment more than its resource, and
/// so names none, as the specification requires of a special character that is
/// not escaped.
fn has_shape(rest: &str, shape: &str) -> bool {
    let given = rest.split('/');
    let expected = shape.split('/');
    given.clone().count() == expected.clone().count()
        && given.zip(expected).all(|(segment, name)| {
            name.starts_with('{') || decode_segment(segment).as_deref() == Some(name.as_bytes())
        })
}

/// Where masters come from: one root, or several that each have a name.
///
/// `R` is an open root, or on the command line the location of one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Roots<R = SourceRoot> {
    /// One root. An identifier is a path in it.
    One(R),
    /// Roots by name. The first segment of an identifier is the name of a
    /// root, and the rest is a path in that root.
    Named(BTreeMap<String, R>),
}

impl<R> Roots<R> {
    /// The same roots, each as `open` makes it.
    ///
    /// # Errors
    ///
    /// The first refusal of `open`, after the name of its root if it has one.
    #[inline]
    pub fn try_map<S, F>(&self, open: F) -> Result<Roots<S>, String>
    where
        F: Fn(&R) -> Result<S, String>,
    {
        match self {
            Self::One(root) => open(root).map(Roots::One),
            Self::Named(roots) => roots
                .iter()
                .map(|(name, root)| match open(root) {
                    Ok(opened) => Ok((name.clone(), opened)),
                    Err(cause) => Err(format!("{name}: {cause}")),
                })
                .collect::<Result<_, _>>()
                .map(Roots::Named),
        }
    }
}

/// As the command line gives them.
impl Display for Roots<String> {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::One(location) => f.write_str(location),
            Self::Named(locations) => {
                let given: Vec<String> = locations
                    .iter()
                    .map(|(name, location)| format!("{name}={location}"))
                    .collect();
                f.write_str(&given.join(" "))
            }
        }
    }
}

impl Roots {
    /// Resolve an identifier to its master.
    ///
    /// # Errors
    ///
    /// [`SourceError::NotFound`] when the identifier names no root, and as
    /// [`SourceRoot::resolve`].
    async fn resolve(&self, id: &Identifier) -> Result<Resolved, SourceError> {
        match self {
            Self::One(root) => root.resolve(id).await,
            Self::Named(roots) => {
                let (name, rest) = id.split_first().ok_or(SourceError::NotFound)?;
                let root = roots.get(name).ok_or(SourceError::NotFound)?;
                root.resolve(&rest).await
            }
        }
    }
}

/// One root, in the backend it is kept in: a local directory or an object
/// store.
#[derive(Debug)]
#[non_exhaustive]
pub enum SourceRoot {
    /// Masters under a local directory.
    Local(LocalRoot),
    /// Masters in an object store.
    Object(ObjectRoot),
}

/// A file or an object that an identifier names, of which nothing is read yet.
enum Stored {
    /// A file on disk.
    Local(LocalFile),
    /// An object, fetched by range as it is read.
    Object(ObjectMaster),
}

/// One resolved master, of which nothing is read yet.
struct Resolved {
    /// What holds it.
    stored: Stored,
    /// Which page of that it is, where the identifier ends in a page's number.
    /// Whether there is such a page is known once the master is opened.
    page: Option<NonZeroU32>,
}

impl SourceRoot {
    /// Resolve an identifier against this root, whichever backend it is.
    ///
    /// What the identifier names as it is written always wins. Only where that
    /// is nothing, and its last segment is a page's number, is what comes
    /// before it looked for.
    ///
    /// # Errors
    ///
    /// [`SourceError::NotFound`] when the identifier resolves to nothing,
    /// and [`SourceError::Io`] for anything the backend could not read.
    async fn resolve(&self, id: &Identifier) -> Result<Resolved, SourceError> {
        match (self.find(id).await, id.split_page()) {
            (Err(SourceError::NotFound), Some((file, page))) => Ok(Resolved {
                stored: self.find(&file).await?,
                page: Some(page),
            }),
            (as_written, _) => Ok(Resolved {
                stored: as_written?,
                page: None,
            }),
        }
    }

    /// The file or the object whose name is the whole of `id`.
    ///
    /// # Errors
    ///
    /// As [`Self::resolve`].
    async fn find(&self, id: &Identifier) -> Result<Stored, SourceError> {
        match self {
            Self::Local(root) => root.resolve(id).map(Stored::Local),
            Self::Object(root) => root.resolve(id).await.map(Stored::Object),
        }
    }
}

impl Resolved {
    /// The source-version pair the `ETag` hashes.
    fn source_version(&self) -> (u64, u64) {
        match &self.stored {
            Stored::Local(file) => file.source_version(),
            Stored::Object(master) => master.source_version(),
        }
    }

    /// Open the master with the decoder its content asks for, under the
    /// `ceiling` of [`App::max_decode_pixels`], its colours converted by
    /// `engine`. It reads the master, so it runs
    /// [on a worker](App::on_a_worker).
    ///
    /// # Errors
    ///
    /// Whatever [`open_master`] refuses, or [`open_page`] of a page.
    fn open(self, ceiling: NonZero<u64>, engine: &Engine) -> Result<Box<dyn Master>, CodecError> {
        match self.stored {
            Stored::Local(file) => opened(file.into_std_file(), self.page, ceiling, engine),
            Stored::Object(master) => opened(master, self.page, ceiling, engine),
        }
    }
}

/// Open the `page` of a master, or the master where no page is named: under
/// this `ceiling` where its kind is decoded whole, which none with pages is.
///
/// # Errors
///
/// As [`Resolved::open`].
fn opened<R>(
    reader: R,
    page: Option<NonZeroU32>,
    ceiling: NonZero<u64>,
    engine: &Engine,
) -> Result<Box<dyn Master>, CodecError>
where
    R: Read + Seek + Send + 'static,
{
    match page {
        Some(number) => open_page(reader, number, engine),
        None => open_master(reader, ceiling, engine),
    }
}

/// Shared server state: source roots, limits, and the bounded decode pool.
#[expect(
    clippy::module_name_repetitions,
    reason = "`app::App` is the application itself; the crate refers to it \
              as `App` everywhere and a synonym would name nothing."
)]
#[expect(
    clippy::exhaustive_structs,
    reason = "the application's own wiring, built exactly once by this \
              crate's binary from its parsed settings. `#[non_exhaustive]` \
              would buy nothing — there is no external constructor to \
              protect — and would cost a constructor of unnamed \
              arguments in place of a struct literal whose field names are \
              the documentation."
)]
#[derive(Debug)]
pub struct App {
    /// Where masters are resolved from.
    pub roots: Roots,
    /// Deployment size limits, published in info.json and enforced.
    pub limits: Limits,
    /// The quality of every JPEG, the one in a PDF included.
    pub jpeg_quality: JpegQuality,
    /// The most pixels of a master that is decoded whole; one of more is
    /// refused.
    pub max_decode_pixels: NonZero<u64>,
    /// How long a cache may keep an image or an info.json.
    pub cache_max_age: Duration,
    /// What `id` values start with. When absent, each is read from its
    /// request.
    pub public_base: Option<PublicBase>,
    /// As many permits as the pool admits requests: a failed try-acquire
    /// means the queue is full → 503 with Retry-After.
    pub admission: Arc<Semaphore>,
    /// Execution permits = workers: bounds the masters being read and
    /// decoded at once; waiting here is bounded because admission already
    /// capped the waiters.
    pub decode_permits: Arc<Semaphore>,
    /// The size of the decode pool, kept for the gauges.
    pub pool: Pool,
    /// The metric set (design spec, Observability).
    pub metrics: Arc<Metrics>,
    /// What converts the colours of every master to sRGB.
    pub colours: Arc<Engine>,
}

impl App {
    /// Route and answer one request. Infallible at the HTTP layer: every
    /// failure becomes a spec-mandated status.
    ///
    /// # Panics
    ///
    /// Only if `hyper`'s response builder rejects statically valid
    /// header/status combinations — structurally impossible.
    #[inline]
    pub async fn handle<B>(self: Arc<Self>, req: Request<B>) -> Response<Full<Bytes>>
    where
        B: Send + Sync,
    {
        let started = Instant::now();
        let route = Route::of(req.uri().path());
        let family = route.family();
        let mut response = self.respond(&req, route).await;
        // What every answer carries, whichever way it was reached.
        response
            .headers_mut()
            .insert("access-control-allow-origin", HeaderValue::from_static("*"));
        if req.method() == Method::HEAD {
            *response.body_mut() = Full::new(Bytes::new());
        }
        self.metrics
            .observe(family, response.status().as_u16(), started.elapsed());
        response
    }

    /// Answer one routed request. The outer `handle` wraps this with the
    /// metrics and with what every answer carries, so no exit path misses
    /// either.
    async fn respond<B>(&self, req: &Request<B>, route: Route<'_>) -> Response<Full<Bytes>>
    where
        B: Sync,
    {
        // A rule on the request and not on any one resource.
        let host = match host_named_by(req) {
            Ok(host) => host,
            Err(message) => return error(Refusal::Host, &message),
        };
        let method = req.method();
        if !METHODS.contains(method) {
            return method_not_allowed();
        }
        if method == Method::OPTIONS {
            return preflight();
        }
        match route {
            Route::Health => built(
                Response::builder()
                    .status(StatusCode::OK)
                    .header(CONTENT_TYPE, "text/plain")
                    .body(Full::new(Bytes::from_static(b"ok\n"))),
            ),
            Route::Metrics => {
                let in_flight = self
                    .pool
                    .workers()
                    .saturating_sub(self.decode_permits.available_permits());
                let admitted = self
                    .pool
                    .admitted()
                    .saturating_sub(self.admission.available_permits());
                let queued = admitted.saturating_sub(in_flight);
                let body = self.metrics.render(in_flight, queued);
                built(
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_TYPE, "text/plain; version=0.0.4")
                        .body(Full::new(Bytes::from(body))),
                )
            }
            Route::BaseRedirect(target) => self.redirect(&target, req, host),
            Route::InfoJson(target) => self.info_json(target, req, host).await,
            Route::Image(target, rest) => self.image(target, rest, req, host).await,
            Route::None => error(Refusal::Resource, "no such resource"),
        }
    }

    /// Lead from the base URI of an image to its info.json.
    fn redirect<B>(
        &self,
        target: &Target<'_>,
        req: &Request<B>,
        host: Option<Authority>,
    ) -> Response<Full<Bytes>> {
        let Ok(id) = Identifier::decode(target.identifier) else {
            return error(Refusal::Identifier, "unknown identifier");
        };
        let base = match self.base(req, host) {
            Ok(base) => base,
            Err(message) => return error(Refusal::Address, &message),
        };
        let document = base.uri_of(Resource::InfoJson(target.version), &id);
        let answer = Response::builder()
            .status(StatusCode::SEE_OTHER)
            .header(LOCATION, document);
        built(varying(answer, base.read_from).body(Full::new(Bytes::new())))
    }

    /// Serve an info.json for one identifier, at either API version.
    async fn info_json<B>(
        &self,
        Target {
            version,
            identifier,
        }: Target<'_>,
        req: &Request<B>,
        host: Option<Authority>,
    ) -> Response<Full<Bytes>>
    where
        B: Sync,
    {
        let Ok(id) = Identifier::decode(identifier) else {
            return error(Refusal::Identifier, "unknown identifier");
        };
        let source = match self.roots.resolve(&id).await {
            Ok(source) => source,
            Err(err) => return source_error(&err),
        };
        let media_type = version.media_type(&list_of(req, &ACCEPT));
        let base = match self.base(req, host) {
            Ok(base) => base,
            Err(message) => return error(Refusal::Address, &message),
        };
        // Validators first: a revalidation hit never opens the master, but for
        // a `*` on a page. A tag was given with the page, and `*` with nothing:
        // whether the page is there, the master alone says.
        let document = Document::Info(InfoInputs {
            identifier: id.as_path(),
            source_version: source.source_version(),
            version,
            media_type,
            limits: self.limits,
            base: base.address.as_str(),
        });
        let validators = Validators::of(
            &document,
            self.cache_max_age,
            Some(base.read_from.unwrap_or(NEGOTIATED)),
        );
        let candidates = list_of(req, &IF_NONE_MATCH);
        let is_held = validators.named_by(&candidates);
        if is_held && (source.page.is_none() || candidates != "*") {
            return validators.not_modified();
        }
        let limits = self.limits;
        let ceiling = self.max_decode_pixels;
        let colours = Arc::clone(&self.colours);
        self.on_a_worker(move |_| {
            let description = match source.open(ceiling, &colours) {
                Ok(master) => master.describe(),
                Err(err) => return codec_error(&err),
            };
            if is_held {
                return validators.not_modified();
            }
            let document_id = base.uri_of(Resource::Base(version), &id);
            let body = match version {
                Version::V3 => Info::new(document_id, &description, limits).to_json(),
                Version::V2 => v2::info_json(&document_id, &description, limits),
            };
            validators.ok(
                version.content_type(media_type),
                &version.profile_link(),
                Bytes::from(body),
            )
        })
        .await
    }

    /// Answer with `work`, which reads a master, on the blocking pool.
    ///
    /// Backpressure: admission bounds the queue (full → 503), and a decode
    /// permit the masters read at once. `work` holds both to its end, and
    /// is told whether a worker is free beside it.
    async fn on_a_worker<F>(&self, work: F) -> Response<Full<Bytes>>
    where
        F: FnOnce(bool) -> Response<Full<Bytes>> + Send + 'static,
    {
        let Ok(admission) = Arc::clone(&self.admission).try_acquire_owned() else {
            return overloaded();
        };
        let Ok(permit) = Arc::clone(&self.decode_permits).acquire_owned().await else {
            return error(Refusal::Failure, "pool closed");
        };
        let spare_worker = worker_is_free(&self.decode_permits);
        task::spawn_blocking(move || {
            let _held = (admission, permit);
            work(spare_worker)
        })
        .await
        .unwrap_or_else(|_| error(Refusal::Failure, "decode task failed"))
    }

    /// Serve one image request: resolve, decode, transform, encode.
    async fn image<B>(
        &self,
        Target {
            version,
            identifier,
        }: Target<'_>,
        rest: &str,
        req: &Request<B>,
        host: Option<Authority>,
    ) -> Response<Full<Bytes>>
    where
        B: Sync,
    {
        let Ok(id) = Identifier::decode(identifier) else {
            return error(Refusal::Identifier, "unknown identifier");
        };
        let parsed = match version {
            Version::V3 => ImageRequest::parse(rest),
            Version::V2 => v2::parse_image_request(rest),
        };
        let request = match parsed {
            Ok(request) => request,
            Err(err) => return parse_error(&err),
        };
        let source = match self.roots.resolve(&id).await {
            Ok(source) => source,
            Err(err) => return source_error(&err),
        };
        let base = match self.base(req, host) {
            Ok(base) => base,
            Err(message) => return error(Refusal::Address, &message),
        };
        let limits = self.limits;
        let jpeg_quality = self.jpeg_quality;
        let ceiling = self.max_decode_pixels;
        let max_age = self.cache_max_age;
        let source_version = source.source_version();
        let candidates = list_of(req, &IF_NONE_MATCH);
        let colours = Arc::clone(&self.colours);
        let answer = move |spare_worker| {
            let mut master = source.open(ceiling, &colours)?;
            master.set_internal_parallelism(spare_worker);
            let (full_w, full_h) = master.dimensions();
            let plan = evaluate(&request, full_w, full_h, master.layout(), limits)
                .map_err(ImageFailure::Eval)?;
            let canonical_path = match version {
                Version::V3 => plan.canonical_path(),
                Version::V2 => v2::canonical_path(&plan),
            };
            // The tag is of the canonical path, so every spelling of the
            // same request revalidates against it — and a hit skips all
            // pixel work.
            let document = Document::Image(ImageInputs {
                identifier: id.as_path(),
                source_version,
                canonical_path: &canonical_path,
                width: plan.out_w.get(),
                height: plan.out_h.get(),
                jpeg_quality: jpeg_quality.applied_to(plan.format),
            });
            let validators = Validators::of(&document, max_age, None);
            if validators.named_by(&candidates) {
                return Ok(validators.not_modified());
            }
            let bytes = pipeline::execute(master.as_mut(), &plan, jpeg_quality)
                .map_err(ImageFailure::Pipeline)?;
            // Optional features `canonicalLinkHeader` + `profileLinkHeader`.
            let link = format!(
                "<{}/{canonical_path}>;rel=\"canonical\", {}",
                base.uri_of(Resource::Base(version), &id),
                version.profile_link()
            );
            Ok::<_, ImageFailure>(validators.ok(
                plan.format.media_type(),
                &link,
                Bytes::from(bytes),
            ))
        };
        self.on_a_worker(|spare_worker| {
            answer(spare_worker).unwrap_or_else(ImageFailure::into_response)
        })
        .await
    }

    /// What the response's `id`/`@id` and canonical link are built from:
    /// `--public-base` when set, otherwise the request, which itself names
    /// `host`.
    ///
    /// # Errors
    ///
    /// As [`address_of`].
    fn base<B>(&self, req: &Request<B>, host: Option<Authority>) -> Result<Base, String> {
        if let Some(address) = &self.public_base {
            return Ok(Base {
                address: address.clone(),
                read_from: None,
            });
        }
        address_of(req, host).map(|address| Base {
            address,
            read_from: Some(NEGOTIATED_AND_ADDRESSED),
        })
    }
}

/// What the addresses in a response start with.
struct Base {
    /// The address.
    address: PublicBase,
    /// What a response that holds it varies with, where it was read from the
    /// request.
    read_from: Option<&'static str>,
}

impl Base {
    /// The URI of this `resource` of the image `id`.
    fn uri_of(&self, resource: Resource, id: &Identifier) -> String {
        let path = resource.pattern().replace(IDENTIFIER, &id.encoded());
        format!("{}{path}", self.address.as_str())
    }
}

/// Failures on the image path, unified for status mapping.
enum ImageFailure {
    /// The master could not be opened or decoded.
    Codec(CodecError),
    /// The request is legal syntax but not against this image.
    Eval(EvalError),
    /// Decode, transform or encode failed.
    Pipeline(PipelineError),
}

impl From<CodecError> for ImageFailure {
    fn from(err: CodecError) -> Self {
        Self::Codec(err)
    }
}

impl ImageFailure {
    /// Map the failure onto its spec-mandated status and message.
    fn into_response(self) -> Response<Full<Bytes>> {
        match self {
            Self::Eval(err) => eval_error(err),
            Self::Codec(err) => codec_error(&err),
            Self::Pipeline(PipelineError::Encode(EncodeError::DimensionsBeyondFormat {
                format: _,
                width: _,
                height: _,
            })) => error(
                Refusal::OutputPastFormat,
                "output too large for this format",
            ),
            Self::Pipeline(err) => error(Refusal::Failure, &err.to_string()),
        }
    }
}

/// The image a `/iiif/3/` or `/iiif/2/` path names.
struct Target<'path> {
    /// Which API version the path was routed under.
    version: Version,
    /// The percent-encoded identifier, still unvalidated.
    identifier: &'path str,
}

/// The resource shapes under `/iiif/3/` and `/iiif/2/`.
enum Route<'path> {
    /// `GET /healthz`.
    Health,
    /// `GET /metrics`.
    Metrics,
    /// A bare identifier, which the spec redirects to its info.json.
    BaseRedirect(Target<'path>),
    /// An info.json request.
    InfoJson(Target<'path>),
    /// An image request, and its unparsed
    /// `{region}/{size}/{rotation}/{quality}.{format}`.
    Image(Target<'path>, &'path str),
    /// Nothing this server routes.
    None,
}

impl<'path> Route<'path> {
    /// Classify a request path, by the patterns of [`Resource::ALL`], of which
    /// no path has two.
    fn of(path: &'path str) -> Self {
        let found = Resource::ALL.into_iter().find_map(|resource| {
            resource
                .read(path)
                .map(|(identifier, rest)| (resource, identifier, rest))
        });
        let Some((resource, identifier, rest)) = found else {
            return Self::None;
        };
        let target = |version| Target {
            version,
            identifier,
        };
        match resource {
            Resource::Health => Self::Health,
            Resource::Metrics => Self::Metrics,
            Resource::Base(version) => Self::BaseRedirect(target(version)),
            Resource::InfoJson(version) => Self::InfoJson(target(version)),
            Resource::Image(version) => Self::Image(target(version), rest),
        }
    }

    /// The family this request is counted under.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "only the two counted families have distinct labels; \
                  every other route is `Other` by definition, and \
                  naming them would be a list to keep in step with the \
                  router for no gain."
    )]
    const fn family(&self) -> Family {
        match self {
            Self::InfoJson(_) => Family::Info,
            Self::Image(_, _) => Family::Image,
            _ => Family::Other,
        }
    }
}

/// The `OPTIONS` preflight response.
fn preflight() -> Response<Full<Bytes>> {
    let methods = allowed_methods();
    built(
        Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(ALLOW, &methods)
            .header("access-control-allow-methods", &methods)
            .header("access-control-allow-headers", "Accept")
            .header("access-control-max-age", "86400")
            .body(Full::new(Bytes::new())),
    )
}

/// The 405 of a method this server does not answer, with `Allow`.
fn method_not_allowed() -> Response<Full<Bytes>> {
    let answer = Response::builder().header(ALLOW, allowed_methods());
    refused(answer, Refusal::Method, "only GET and HEAD")
}

/// The answer to a request that is refused, which says why in plain text.
fn error(refusal: Refusal, message: &str) -> Response<Full<Bytes>> {
    refused(Response::builder(), refusal, message)
}

/// [`error`], beside the headers that `answer` has.
fn refused(answer: Builder, refusal: Refusal, message: &str) -> Response<Full<Bytes>> {
    built(
        answer
            .status(refusal.status())
            .header(CONTENT_TYPE, "text/plain; charset=utf-8")
            .body(Full::new(Bytes::from(format!("{message}\n")))),
    )
}

/// The 503 the admission bound returns, with `Retry-After`.
fn overloaded() -> Response<Full<Bytes>> {
    let answer = Response::builder().header(RETRY_AFTER, "2");
    refused(answer, Refusal::Overload, "decode pool saturated")
}

/// The refusal of a request that does not parse, by the component at fault.
fn parse_error(err: &ParseError) -> Response<Full<Bytes>> {
    let refusal = match err.component {
        Component::Region => Refusal::Region,
        Component::Size => Refusal::Size,
        Component::Rotation => Refusal::Rotation,
        Component::Quality => Refusal::Quality,
        Component::Format => Refusal::Format,
        Component::Structure => Refusal::Path,
    };
    error(refusal, &err.to_string())
}

/// The refusal of a request that parses, and asks this image for what it has
/// not.
fn eval_error(err: EvalError) -> Response<Full<Bytes>> {
    let refusal = match err {
        EvalError::RegionOutOfBounds => Refusal::RegionOutOfBounds,
        EvalError::UpscaleWithoutFlag => Refusal::UpscaleWithoutFlag,
        EvalError::BelowOnePixel => Refusal::BelowOnePixel,
        EvalError::ExceedsLimits => Refusal::ExceedsLimits,
    };
    error(refusal, &err.to_string())
}

/// Map a source failure onto 404 or 500.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "only NotFound has a distinct status; everything else a source \
              can fail with is a 500 to the client, and enumerating them \
              would leak backend detail into the response mapping."
)]
fn source_error(err: &SourceError) -> Response<Full<Bytes>> {
    match err {
        SourceError::NotFound => error(Refusal::Identifier, "unknown identifier"),
        _ => error(Refusal::Source, "source read failed"),
    }
}

/// Map a codec failure onto its status; a ceiling refusal is 403.
fn codec_error(err: &CodecError) -> Response<Full<Bytes>> {
    match err {
        // An operator-side master problem: the identifier exists but is
        // outside the supported matrix. 500-class (the client did nothing
        // wrong), message actionable.
        CodecError::Unsupported { what: _, remedy: _ } => {
            error(Refusal::MasterUnsupported, &err.to_string())
        }
        CodecError::Corrupt { what: _, remedy: _ } => {
            error(Refusal::MasterCorrupt, &err.to_string())
        }
        // A deliberate resource-ceiling refusal: the master is fine and
        // the server is healthy, so a 500 would misdirect both operators
        // and monitoring. 403 is the Image API's status for a refused
        // operation (also the incumbent's answer for its max_pixels
        // ceiling); the message carries the conversion advice.
        CodecError::LimitExceeded { what: _, remedy: _ } => {
            error(Refusal::MasterPastCeiling, &err.to_string())
        }
        // The identifier names nothing, which only the open master could say.
        CodecError::NoSuchPage => source_error(&SourceError::NotFound),
        // Raster failures and any future variant are both "the pipeline
        // could not produce an image", which is a 500 either way.
        CodecError::Raster(_) | _ => error(Refusal::Failure, "pipeline failure"),
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::Semaphore;

    use super::{MediaType, negotiated, thousandths, worker_is_free};

    #[test]
    fn a_worker_is_free_until_every_permit_is_held() {
        let permits = Semaphore::new(2);
        assert!(worker_is_free(&permits), "both free");
        let _first = permits.try_acquire().expect("a permit is left");
        assert!(worker_is_free(&permits), "one free");
        let _second = permits.try_acquire().expect("a permit is left");
        assert!(!worker_is_free(&permits), "none free");
    }

    #[test]
    fn the_preferred_type_answers_unless_the_other_is_wanted_more() {
        for (accept, chosen) in [
            ("", MediaType::JsonLd),
            ("*/*", MediaType::JsonLd),
            ("application/*", MediaType::JsonLd),
            ("application/json", MediaType::Json),
            ("application/ld+json", MediaType::JsonLd),
            ("application/ld+json;q=0, application/json", MediaType::Json),
            (
                "application/ld+json;q=0.5, application/json;q=0.8",
                MediaType::Json,
            ),
            ("application/json;q=0.5, */*", MediaType::JsonLd),
            ("Application/JSON ; Q=1.000", MediaType::Json),
            ("application/ld+json;profile=\"x\"", MediaType::JsonLd),
            ("application/json;q=2, text/html", MediaType::JsonLd),
        ] {
            assert_eq!(
                negotiated(accept, MediaType::JsonLd, MediaType::Json),
                chosen,
                "{accept}"
            );
        }
        for (accept, chosen) in [
            ("*/*", MediaType::Json),
            ("application/ld+json", MediaType::JsonLd),
        ] {
            assert_eq!(
                negotiated(accept, MediaType::Json, MediaType::JsonLd),
                chosen,
                "{accept}"
            );
        }
    }

    #[test]
    fn the_closest_range_gives_the_weight() {
        for (accept, chosen) in [
            // Exactly, before `type/*`, before `*/*`, in any order.
            ("application/*;q=0, application/json", MediaType::Json),
            ("*/*, application/ld+json;q=0", MediaType::Json),
            (
                "*/*;q=0, application/*, application/json;q=0.5",
                MediaType::JsonLd,
            ),
            // A type that is refused is wanted no more than one unnamed.
            ("application/json;q=0", MediaType::JsonLd),
            // A range named twice weighs the most it is given.
            (
                "application/json;q=0.2, application/json, application/ld+json;q=0.5",
                MediaType::Json,
            ),
            (
                "application/json, application/json;q=0.2, application/ld+json;q=0.5",
                MediaType::Json,
            ),
        ] {
            assert_eq!(
                negotiated(accept, MediaType::JsonLd, MediaType::Json),
                chosen,
                "{accept}"
            );
        }
    }

    #[test]
    fn a_quoted_parameter_is_no_member_and_no_weight() {
        for (accept, chosen) in [
            ("text/html;a=\", application/json, \"", MediaType::JsonLd),
            ("application/json;a=\";q=0\"", MediaType::Json),
            // An escaped quote does not end the string.
            (r#"text/html;a="\", application/json, ""#, MediaType::JsonLd),
            // An escaped backslash does not escape the quote after it.
            (r#"text/html;a="\\", application/json"#, MediaType::Json),
            // A backslash outside a quoted string escapes nothing.
            (r#"text/html;a=\", application/json, ""#, MediaType::JsonLd),
        ] {
            assert_eq!(
                negotiated(accept, MediaType::JsonLd, MediaType::Json),
                chosen,
                "{accept}"
            );
        }
    }

    #[test]
    fn a_weight_is_zero_to_one_with_at_most_three_decimals() {
        for (weight, value) in [
            ("0", Some(0)),
            ("0.", Some(0)),
            ("0.5", Some(500)),
            ("0.05", Some(50)),
            ("0.999", Some(999)),
            ("1", Some(1000)),
            ("1.000", Some(1000)),
            ("1.001", None),
            ("0.1234", None),
            ("0.+1", None),
            ("2", None),
            ("00", None),
            ("-0", None),
            ("", None),
        ] {
            assert_eq!(thousandths(weight), value, "{weight}");
        }
    }
}
