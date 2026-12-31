// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The command line: what the arguments ask for, and every command but
//! `serve`, which `main.rs` runs.
//!
//! A command's result goes to the output it is given, and its diagnostics
//! to the error stream.

extern crate alloc;

use alloc::{collections::BTreeMap, sync::Arc};
use core::{
    error::Error,
    fmt::{self, Display},
    iter,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    num::{NonZero, NonZeroU32},
    ops::ControlFlow,
    str::FromStr,
    time::Duration,
};
use std::{
    collections::HashSet,
    env::VarError,
    ffi::OsString,
    fs,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
};

use hyper::{
    Uri,
    http::uri::{Authority, Scheme},
};
use iiif_core::{
    codec::{
        CodecError, DEFAULT_MAX_DECODE_PIXELS, Master, MasterKind, count_pages, open_master,
        open_page,
    },
    colour::Engine,
    encode::JpegQuality,
    eval::evaluate,
    grammar::ImageRequest,
    ident::Identifier,
    info::Limits,
    pipeline::execute,
    source::SourceError,
};
use iiif_sources::{
    BlockCache, ListError, LocalFile, ObjectEntry, ObjectRoot, StoreKind, store_kind,
};
use strum::VariantArray;
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader},
    net::TcpStream,
    runtime::{self, Handle, Runtime},
    time::timeout,
};

use crate::{REVISION, app::Roots, pool::Pool};

/// A command, by the word a command line starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::VariantArray)]
#[non_exhaustive]
pub enum Verb {
    /// Run the server.
    Serve,
    /// Inspect masters.
    Check,
    /// Probe a running server.
    Healthcheck,
    /// Print the version.
    Version,
    /// Print the usage.
    Help,
}

impl Verb {
    /// Every command there is.
    pub const VARIANTS: &[Self] = <Self as VariantArray>::VARIANTS;

    /// The words that name it.
    #[must_use = "this only lists the words, and runs no command"]
    #[inline]
    pub const fn names(self) -> &'static [&'static str] {
        match self {
            Self::Serve => &["serve"],
            Self::Check => &["check"],
            Self::Healthcheck => &["healthcheck"],
            Self::Version => &["--version", "-V"],
            Self::Help => &["--help", "-h"],
        }
    }

    /// The flags it takes. One that several commands take means the same to
    /// each.
    #[must_use = "this only lists the flags, and reads none"]
    #[inline]
    pub const fn flags(self) -> &'static [Flag] {
        match self {
            Self::Serve => Flag::VARIANTS,
            Self::Check => &[Flag::Endpoint, Flag::MaxDecodePixels, Flag::StoreTimeout],
            Self::Healthcheck | Self::Version | Self::Help => &[],
        }
    }

    /// The command that `word` names.
    fn named(word: &str) -> Option<Self> {
        Self::VARIANTS
            .iter()
            .copied()
            .find(|verb| verb.names().contains(&word))
    }

    /// The flag that `word` is, where this command takes it.
    fn flag(self, word: &str) -> Option<Flag> {
        self.flags()
            .iter()
            .copied()
            .find(|flag| flag.name() == word)
    }
}

/// A flag, which is followed by its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::VariantArray)]
#[non_exhaustive]
pub enum Flag {
    /// Sets [`Config::bind`].
    Bind,
    /// Sets [`Config::max_width`].
    MaxWidth,
    /// Sets [`Config::max_height`].
    MaxHeight,
    /// Sets [`Config::max_area`].
    MaxArea,
    /// Sets [`Config::jpeg_quality`].
    JpegQuality,
    /// Sets the workers of [`Config::pool`].
    Workers,
    /// Sets the queue of [`Config::pool`].
    QueueDepth,
    /// Sets [`Config::public_base`].
    PublicBase,
    /// Sets [`Config::endpoint`].
    Endpoint,
    /// Sets [`Config::source_cache`].
    SourceCache,
    /// Sets [`Config::cache_max_age`].
    CacheMaxAge,
    /// Sets [`Config::drain_timeout`].
    DrainTimeout,
    /// Sets [`Config::max_decode_pixels`].
    MaxDecodePixels,
    /// Sets [`Config::log_format`].
    LogFormat,
    /// Sets [`Config::idle_timeout`].
    IdleTimeout,
    /// Sets [`Config::store_timeout`].
    StoreTimeout,
}

impl Flag {
    /// Every flag there is.
    pub const VARIANTS: &[Self] = <Self as VariantArray>::VARIANTS;

    /// The flag as it is written.
    #[must_use = "this only spells the flag, and has no other effect"]
    #[inline]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Bind => "--bind",
            Self::MaxWidth => "--max-width",
            Self::MaxHeight => "--max-height",
            Self::MaxArea => "--max-area",
            Self::JpegQuality => "--jpeg-quality",
            Self::Workers => "--workers",
            Self::QueueDepth => "--queue-depth",
            Self::PublicBase => "--public-base",
            Self::Endpoint => "--endpoint",
            Self::SourceCache => "--source-cache",
            Self::CacheMaxAge => "--cache-max-age",
            Self::DrainTimeout => "--drain-timeout",
            Self::MaxDecodePixels => "--max-decode-pixels",
            Self::LogFormat => "--log-format",
            Self::IdleTimeout => "--idle-timeout",
            Self::StoreTimeout => "--store-timeout",
        }
    }

    /// The form of its value, as the usage has it.
    const fn value_form(self) -> &'static str {
        match self {
            Self::Bind => "ADDR",
            Self::MaxWidth
            | Self::MaxHeight
            | Self::MaxArea
            | Self::JpegQuality
            | Self::Workers
            | Self::QueueDepth
            | Self::MaxDecodePixels => "N",
            Self::PublicBase | Self::Endpoint => "URL",
            Self::SourceCache => "BYTES",
            Self::CacheMaxAge | Self::DrainTimeout | Self::IdleTimeout | Self::StoreTimeout => {
                "SECONDS"
            }
            Self::LogFormat => "text|json",
        }
    }

    /// The environment variable that sets what this flag sets.
    #[must_use = "this only spells the name: the variable is not read"]
    #[inline]
    pub fn variable(self) -> String {
        let name = self.name().trim_start_matches('-').replace('-', "_");
        format!("IIIF_SERVER_{}", name.to_ascii_uppercase())
    }

    /// What holds where nothing sets it: a value as it would be given, `none`,
    /// or what the machine decides, in words.
    #[must_use = "this only writes the default as text: no setting takes it from here"]
    #[inline]
    pub fn default_value(self) -> String {
        let unset = Settings::default();
        match self {
            Self::Bind => unset.bind.to_string(),
            Self::MaxWidth => unset.max_width.to_string(),
            Self::MaxHeight => unset.max_height.to_string(),
            Self::MaxArea => unset.max_area.to_string(),
            Self::JpegQuality => unset.jpeg_quality.to_string(),
            Self::Workers => "CPU count".to_owned(),
            Self::QueueDepth => unset.queue_depth.value.to_string(),
            Self::PublicBase | Self::Endpoint => "none".to_owned(),
            Self::SourceCache => unset.source_cache.value.to_string(),
            Self::CacheMaxAge => unset.cache_max_age.as_secs().to_string(),
            Self::DrainTimeout => unset.drain_timeout.as_secs().to_string(),
            Self::MaxDecodePixels => unset.max_decode_pixels.to_string(),
            Self::LogFormat => unset.log_format.as_str().to_owned(),
            Self::IdleTimeout => unset.idle_timeout.as_secs().to_string(),
            Self::StoreTimeout => unset.store_timeout.value.as_secs().to_string(),
        }
    }
}

/// The flags of `verb` as the usage has them, each with the form of its value.
fn synopsis(verb: Verb) -> String {
    let flags: Vec<String> = verb
        .flags()
        .iter()
        .map(|flag| format!("[{} {}]", flag.name(), flag.value_form()))
        .collect();
    flags.join(" ")
}

/// The variables of the flags of `serve`, in lines of fewer than 78 characters
/// before their comma.
fn variables() -> String {
    let mut lines: Vec<String> = Vec::new();
    for flag in Verb::Serve.flags() {
        let name = flag.variable();
        if let Some(line) = lines.last_mut() {
            let longer = format!("{line}, {name}");
            if longer.len() < 78 {
                *line = longer;
                continue;
            }
        }
        lines.push(name);
    }
    lines.join(",\n")
}

/// The `--help` text, also printed beside a flag error. Its flags, its
/// variables and its defaults are those the server reads.
fn usage() -> String {
    format!(
        "usage: iiif-server serve <root> | <name>=<root>... {serve_flags}
    iiif-server check <root>... {check_flags}
    iiif-server healthcheck [ADDR]
    iiif-server --version | --help

<root> is a local directory, s3://bucket/prefix, gs://bucket/prefix or
az://container/prefix (credentials from the environment; --endpoint for
S3-compatible services). Several roots are served under a name each, which is
the first segment of an identifier: with maps=./maps, maps%2Fsheet1.tif is
sheet1.tif in ./maps. Where a directory called a=b exists, a=b is refused:
write ./a=b for the directory.

A master in an object store is read by range, and the parts read last are
kept in memory for the next request: {source_cache} bytes of them, or as many as
--source-cache gives. 0 keeps none. A read fails where the store has not
answered within {store_timeout} seconds, tries included, or within --store-timeout, which is
1 or more.

A TIFF of several pages is served a page at a time: scan.tif%2F2 is the second
page of scan.tif, and scan.tif its first.

A cache may keep an answer for {cache_max_age} seconds, or for --cache-max-age. A server
that is stopped waits up to {drain_timeout} seconds, or --drain-timeout, for the requests it
has. A master of any kind but TIFF, JPEG 2000 and JPEG XL is decoded whole, and
one of more than {max_decode_pixels} pixels, or --max-decode-pixels, is refused. So is a
request that would take more memory of a JPEG XL than such a master does.

The log is lines of text, or one JSON object a line, as --log-format gives text
or json. The default is {log_format}.

A connection is closed when its client sends no whole request for {idle_timeout} seconds,
or takes nothing of an answer for as long. --idle-timeout gives another limit,
of 1 second or more.

A JPEG, and the one in a PDF, is encoded at quality {jpeg_quality}, or at the one that
--jpeg-quality gives: 1 is the fewest bytes, and 100 the closest picture.

`check` inspects the masters under each <root>, or the one it names, and prints
serving advice, for each page on a line of its own. It opens no connection for a
local path. A file whose name starts with -- is written with its path: ./--name.

`healthcheck` probes a running server's /healthz (default {DEFAULT_ADDRESS}) and
exits 0 when it answers 200 \u{2014} it exists so the container image, which
holds nothing but this binary, can still declare a HEALTHCHECK.

Each flag of `serve` can be set by an environment variable instead:
{variables}. A
flag holds over its variable, for `check` too, whose flags are --endpoint,
--max-decode-pixels and --store-timeout. The container image's command gives
--bind, so IIIF_SERVER_BIND does nothing there unless that command is replaced.",
        serve_flags = synopsis(Verb::Serve),
        check_flags = synopsis(Verb::Check),
        source_cache = Flag::SourceCache.default_value(),
        store_timeout = Flag::StoreTimeout.default_value(),
        cache_max_age = Flag::CacheMaxAge.default_value(),
        drain_timeout = Flag::DrainTimeout.default_value(),
        max_decode_pixels = Flag::MaxDecodePixels.default_value(),
        log_format = Flag::LogFormat.default_value(),
        idle_timeout = Flag::IdleTimeout.default_value(),
        jpeg_quality = Flag::JpegQuality.default_value(),
        variables = variables(),
    )
}

/// Where `serve` listens and `healthcheck` asks, unless told otherwise.
const DEFAULT_ADDRESS: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 6363));

/// The requests that wait for a worker, unless told otherwise.
const DEFAULT_QUEUE_DEPTH: usize = 64;

/// The largest output width and height, unless told otherwise.
#[expect(
    clippy::expect_used,
    reason = "evaluated at compile time: a zero here does not build."
)]
const DEFAULT_EDGE: NonZero<u32> = NonZero::new(8192).expect("not zero");

/// The largest output area, unless told otherwise: 32 megapixels.
#[expect(
    clippy::expect_used,
    reason = "evaluated at compile time: a zero here does not build."
)]
const DEFAULT_AREA: NonZero<u64> = NonZero::new(32 * 1024 * 1024).expect("not zero");

/// The most bytes of masters in object stores held in memory, unless told
/// otherwise: 256 MiB.
const DEFAULT_SOURCE_CACHE: u64 = 256 * 1024 * 1024;

/// How long a cache may keep an answer, unless told otherwise: an hour.
const DEFAULT_CACHE_MAX_AGE: Duration = Duration::from_secs(3600);

/// How long a stop waits for the requests in flight, unless told otherwise.
///
/// Docker kills a container 10 seconds after it asks it to stop, and
/// Kubernetes after 30, so this expires first and the exit stays the server's
/// own.
const DEFAULT_DRAIN_TIMEOUT: Duration = Duration::from_secs(8);

/// How long a connection may be idle, unless told otherwise.
///
/// A reverse proxy commonly keeps an idle connection to its upstream for 60
/// seconds, so it closes first, and sends no request down a connection this
/// server has just closed.
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(75);

/// The longest one read from an object store may take, unless told otherwise.
const DEFAULT_STORE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long the self-probe waits for the whole exchange. Deliberately short:
/// the orchestrator's own healthcheck timeout is the real budget, and a probe
/// that outlives it is worse than one that fails.
const HEALTHCHECK_TIMEOUT: Duration = Duration::from_secs(3);

/// How much of an answer the self-probe reads looking for its status line.
const STATUS_LINE_LIMIT: u64 = 128;

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    /// `serve <roots> [flags]`: run the server.
    Serve(Config),
    /// `check <root>... [flags]`: inspect masters.
    Check(Targets),
    /// `healthcheck [ADDR]`: probe a running server.
    Healthcheck(SocketAddr),
    /// `--version`: print the version.
    Version,
    /// `--help`: print [`usage`].
    Help,
}

/// What `check` inspects.
#[derive(Debug, PartialEq, Eq)]
struct Targets {
    /// Where each is: a local path, or the address of an object store, as a
    /// root of `serve` is given.
    locations: Vec<String>,
    /// As [`Config::endpoint`].
    endpoint: Option<String>,
    /// As [`Config::max_decode_pixels`].
    max_decode_pixels: NonZero<u64>,
    /// As [`Config::store_timeout`].
    store_timeout: Duration,
}

/// Deployment knobs, all optional but the roots. Parsed by hand: a handful
/// of flags does not justify a dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Config {
    /// Where each image root is: a local path, or the address of an object
    /// store, as `s3://bucket/prefix`, `gs://bucket/prefix` or
    /// `az://container/prefix`.
    pub roots: Roots<String>,
    /// Listen address.
    pub bind: SocketAddr,
    /// Published and enforced maximum output width.
    pub max_width: NonZero<u32>,
    /// Published and enforced maximum output height.
    pub max_height: NonZero<u32>,
    /// Published and enforced maximum output area.
    pub max_area: NonZero<u64>,
    /// The quality of every JPEG, the one in a PDF included.
    pub jpeg_quality: JpegQuality,
    /// The decode pool: its workers, and the requests that wait for them.
    pub pool: Pool,
    /// What `id`/`@id` start with, whatever a request says of the address it
    /// was sent to.
    pub public_base: Option<PublicBase>,
    /// S3-compatible endpoint URL, for non-AWS object stores. Only beside an
    /// S3 root, and for every one.
    pub endpoint: Option<String>,
    /// The most bytes of masters in object stores held in memory, for every
    /// such root together.
    pub source_cache: u64,
    /// How long a cache may keep an image or an info.json.
    pub cache_max_age: Duration,
    /// How long a stop waits for the requests in flight. A client can take an
    /// answer as slowly as it likes, so there is always a limit.
    pub drain_timeout: Duration,
    /// The most pixels of a master that is decoded whole, whose memory is also
    /// the most that a decode of a JPEG XL takes.
    pub max_decode_pixels: NonZero<u64>,
    /// The form of the log on the standard output.
    pub log_format: LogFormat,
    /// How long a client may take to send the whole head of a request, and how
    /// long it may take nothing of an answer, before its connection is closed.
    /// While an answer is made no limit runs.
    pub idle_timeout: Duration,
    /// The longest one read of a master from an object store may take, with
    /// every try at it. A listing and a look at an object are bounded alike.
    pub store_timeout: Duration,
}

/// The form of the log on the standard output.
#[expect(
    clippy::exhaustive_enums,
    reason = "this crate's binary builds the log of each form, and one added \
              here without an arm there must not build. `#[non_exhaustive]` \
              would make that a wildcard's."
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    /// Lines of text, in colour at a terminal.
    Text,
    /// One JSON object a line.
    Json,
}

impl LogFormat {
    /// The form as the command line has it.
    const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Json => "json",
        }
    }
}

impl FromStr for LogFormat {
    type Err = &'static str;

    #[inline]
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        [Self::Text, Self::Json]
            .into_iter()
            .find(|form| form.as_str() == text)
            .ok_or("neither text nor json")
    }
}

/// The address clients reach this server at: `http://` or `https://`, a
/// host, and the path prefix of a proxy that serves it under one.
///
/// It has no slash at its end, so a path that starts with one follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicBase(String);

impl PublicBase {
    /// The address `text` gives, less the slashes at its end.
    ///
    /// # Errors
    ///
    /// `text` is not such an address; the message starts with `name`, the
    /// flag or the variable that gave it.
    #[inline]
    pub fn new(name: &str, text: &str) -> Result<Self, String> {
        let uri: Uri = parse_value(name, text)?;
        // The parser refuses such a letter in a host, and lets a path have it.
        if !uri.path().is_ascii() {
            return Err(format!("{name}: invalid uri character"));
        }
        let Some(scheme @ ("http" | "https")) = uri.scheme_str() else {
            return Err(format!("{name} needs http:// or https://"));
        };
        // A port alone, as in `http://:80`, is an authority with no host.
        let Some(authority) = uri.authority().filter(|given| !given.host().is_empty()) else {
            return Err(format!("{name} needs a host"));
        };
        if uri.query().is_some() {
            return Err(format!("{name} takes no query"));
        }
        let prefix = uri.path().trim_end_matches('/');
        Ok(Self(format!("{scheme}://{authority}{prefix}")))
    }

    /// The address of a `host` that has no user before it.
    pub(crate) fn from_parts(scheme: &Scheme, host: &Authority) -> Self {
        Self(format!("{scheme}://{host}"))
    }

    /// The address as text.
    #[must_use = "this only lends the text, and has no other effect"]
    #[inline]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Do what the arguments after the program name ask for: break with the
/// exit code of a command that has ended, or continue with the server to
/// run.
///
/// `variable` looks up an environment variable, as [`std::env::var`] does,
/// and `exists` a path, as [`Path::exists`] does.
///
/// The streams are taken whole, so a lock handed in is released on return
/// and the server cannot run under it. Its log is written by other threads.
#[inline]
pub fn run<V, P, O, E>(
    args: &[String],
    variable: V,
    exists: P,
    mut out: O,
    mut err: E,
) -> ControlFlow<ExitCode, Config>
where
    V: Fn(&str) -> Result<String, VarError>,
    P: Fn(&Path) -> bool,
    O: Write,
    E: Write,
{
    // Whoever was reading has gone, so there is nobody to tell why.
    answer(args, variable, exists, &mut out, &mut err)
        .unwrap_or(ControlFlow::Break(ExitCode::FAILURE))
}

/// [`run`], before a stream that fails is made an exit code.
///
/// # Errors
///
/// `out` or `err` refuses a line.
fn answer<V, P, O, E>(
    args: &[String],
    variable: V,
    exists: P,
    out: &mut O,
    err: &mut E,
) -> io::Result<ControlFlow<ExitCode, Config>>
where
    V: Fn(&str) -> Result<String, VarError>,
    P: Fn(&Path) -> bool,
    O: Write,
    E: Write,
{
    let code = match parse_args(args, variable, exists) {
        Ok(Command::Serve(config)) => return Ok(ControlFlow::Continue(config)),
        Ok(Command::Check(targets)) => run_check(&targets, out, err)?,
        Ok(Command::Healthcheck(addr)) => run_healthcheck(addr, HEALTHCHECK_TIMEOUT, err)?,
        Ok(Command::Version) => {
            writeln!(out, "{}", version_line(REVISION))?;
            ExitCode::SUCCESS
        }
        Ok(Command::Help) => {
            writeln!(out, "{}", usage())?;
            ExitCode::SUCCESS
        }
        Err(message) => {
            writeln!(err, "{message}")?;
            ExitCode::FAILURE
        }
    };
    Ok(ControlFlow::Break(code))
}

/// Parse the arguments after the program name. Each command is matched with all
/// that follows it, so an argument that no command reads is an error.
///
/// # Errors
///
/// A message ready to print: the offending argument or variable, or
/// [`usage`].
fn parse_args(
    args: &[String],
    variable: impl Fn(&str) -> Result<String, VarError>,
    exists: impl Fn(&Path) -> bool,
) -> Result<Command, String> {
    let given: Vec<&str> = args.iter().map(String::as_str).collect();
    let [word, rest @ ..] = given.as_slice() else {
        return Err(usage());
    };
    match (Verb::named(word), rest) {
        (Some(Verb::Version), []) => Ok(Command::Version),
        (Some(Verb::Help), []) => Ok(Command::Help),
        (Some(Verb::Healthcheck), []) => Ok(Command::Healthcheck(DEFAULT_ADDRESS)),
        (Some(Verb::Healthcheck), [raw]) => raw
            .parse()
            .map(Command::Healthcheck)
            .map_err(|err| format!("healthcheck: {raw}: {err}")),
        (Some(Verb::Check), _) => parse_check(rest, variable).map(Command::Check),
        (Some(Verb::Serve), _) => {
            parse_serve(rest.iter().copied(), variable, exists).map(Command::Serve)
        }
        _ => Err(usage()),
    }
}

/// A value, and what gave it.
struct Given<T> {
    /// The value.
    value: T,
    /// The flag or the variable that gave it, for a message, where one did.
    name: Option<String>,
}

impl<T> Given<T> {
    /// The value that `name` gives.
    const fn by(value: T, name: String) -> Self {
        Self {
            value,
            name: Some(name),
        }
    }

    /// The value that holds where nothing gives one.
    const fn unset(value: T) -> Self {
        Self { value, name: None }
    }
}

/// What the flags of a command set, each at its default until one is read.
struct Settings {
    /// As [`Config::bind`].
    bind: SocketAddr,
    /// As [`Config::max_width`].
    max_width: NonZero<u32>,
    /// As [`Config::max_height`].
    max_height: NonZero<u32>,
    /// As [`Config::max_area`].
    max_area: NonZero<u64>,
    /// As [`Config::jpeg_quality`].
    jpeg_quality: JpegQuality,
    /// The workers of [`Config::pool`], not yet judged.
    workers: Given<usize>,
    /// The queue of [`Config::pool`], not yet judged.
    queue_depth: Given<usize>,
    /// As [`Config::public_base`].
    public_base: Option<PublicBase>,
    /// As [`Config::endpoint`].
    endpoint: Given<Option<String>>,
    /// As [`Config::source_cache`].
    source_cache: Given<u64>,
    /// As [`Config::cache_max_age`].
    cache_max_age: Duration,
    /// As [`Config::drain_timeout`].
    drain_timeout: Duration,
    /// As [`Config::max_decode_pixels`].
    max_decode_pixels: NonZero<u64>,
    /// As [`Config::log_format`].
    log_format: LogFormat,
    /// As [`Config::idle_timeout`].
    idle_timeout: Duration,
    /// As [`Config::store_timeout`].
    store_timeout: Given<Duration>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            bind: DEFAULT_ADDRESS,
            max_width: DEFAULT_EDGE,
            max_height: DEFAULT_EDGE,
            max_area: DEFAULT_AREA,
            jpeg_quality: JpegQuality::DEFAULT,
            workers: Given::unset(thread::available_parallelism().map_or(4, NonZero::get)),
            queue_depth: Given::unset(DEFAULT_QUEUE_DEPTH),
            public_base: None,
            endpoint: Given::unset(None),
            source_cache: Given::unset(DEFAULT_SOURCE_CACHE),
            cache_max_age: DEFAULT_CACHE_MAX_AGE,
            drain_timeout: DEFAULT_DRAIN_TIMEOUT,
            max_decode_pixels: DEFAULT_MAX_DECODE_PIXELS,
            log_format: LogFormat::Text,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            store_timeout: Given::unset(DEFAULT_STORE_TIMEOUT),
        }
    }
}

impl Settings {
    /// What `verb` is told: by the variables of its flags that are set, and
    /// then by the flags `given`, of which the last holds.
    ///
    /// # Errors
    ///
    /// The first setting that cannot be read, or whose value is refused.
    fn of(
        verb: Verb,
        variable: impl Fn(&str) -> Result<String, VarError>,
        given: impl Iterator<Item = Result<Setting, String>>,
    ) -> Result<Self, String> {
        let from_variables = verb
            .flags()
            .iter()
            .filter_map(|flag| from_variable(*flag, &variable));
        let mut settings = Self::default();
        for setting in from_variables.chain(given) {
            settings.set(setting?)?;
        }
        Ok(settings)
    }

    /// Take one setting.
    ///
    /// # Errors
    ///
    /// Its value is refused; the message starts with what gave it.
    fn set(&mut self, Setting { flag, name, value }: Setting) -> Result<(), String> {
        match flag {
            Flag::Bind => self.bind = parse_value(&name, &value)?,
            Flag::MaxWidth => self.max_width = parse_value(&name, &value)?,
            Flag::MaxHeight => self.max_height = parse_value(&name, &value)?,
            Flag::MaxArea => self.max_area = parse_value(&name, &value)?,
            Flag::JpegQuality => self.jpeg_quality = parse_value(&name, &value)?,
            Flag::Workers => self.workers = Given::by(parse_value(&name, &value)?, name),
            Flag::QueueDepth => {
                self.queue_depth = Given::by(parse_value(&name, &value)?, name);
            }
            Flag::PublicBase => self.public_base = Some(PublicBase::new(&name, &value)?),
            Flag::Endpoint => self.endpoint = Given::by(Some(value), name),
            Flag::SourceCache => {
                self.source_cache = Given::by(parse_value(&name, &value)?, name);
            }
            Flag::CacheMaxAge => self.cache_max_age = parse_seconds(&name, &value)?,
            Flag::DrainTimeout => self.drain_timeout = parse_seconds(&name, &value)?,
            Flag::MaxDecodePixels => self.max_decode_pixels = parse_value(&name, &value)?,
            Flag::LogFormat => self.log_format = parse_value(&name, &value)?,
            Flag::IdleTimeout => self.idle_timeout = parse_seconds_from_one(&name, &value)?,
            Flag::StoreTimeout => {
                self.store_timeout = Given::by(parse_seconds_from_one(&name, &value)?, name);
            }
        }
        Ok(())
    }

    /// Refuse a setting of an object store where none of `locations` is in one
    /// that takes it. `given` is how the command line has them.
    ///
    /// # Errors
    ///
    /// As [`needs_s3`] and [`needs_a_store`].
    fn suit(&self, locations: &[&str], given: &str) -> Result<(), String> {
        if let Some(name) = &self.endpoint.name {
            needs_s3(name, locations, given)?;
        }
        for name in [&self.source_cache.name, &self.store_timeout.name]
            .into_iter()
            .flatten()
        {
            needs_a_store(name, locations, given)?;
        }
        Ok(())
    }

    /// The pool of the workers and the queue. Both are judged here, once the
    /// last of a repeated setting is known.
    ///
    /// # Errors
    ///
    /// There are no workers, or as [`Pool::new`].
    fn pool(&self) -> Result<Pool, String> {
        let workers_name = self.workers.name.as_deref().unwrap_or(Flag::Workers.name());
        let queue_depth_name = self
            .queue_depth
            .name
            .as_deref()
            .unwrap_or(Flag::QueueDepth.name());
        let workers = NonZero::new(self.workers.value)
            .ok_or_else(|| format!("{workers_name} must be at least 1"))?;
        Pool::new(
            (workers, workers_name),
            (self.queue_depth.value, queue_depth_name),
        )
    }
}

/// Parse what follows `check`: what it inspects, then flags in any order. The
/// variables that are set are read as flags given before those.
///
/// # Errors
///
/// As [`parse_args`].
fn parse_check(
    rest: &[&str],
    variable: impl Fn(&str) -> Result<String, VarError>,
) -> Result<Targets, String> {
    let first_flag = rest.iter().position(|arg| arg.starts_with("--"));
    let (locations, flags) = rest.split_at(first_flag.unwrap_or(rest.len()));
    if locations.is_empty() {
        return Err(usage());
    }
    let settings = Settings::of(
        Verb::Check,
        variable,
        flags.chunks(2).map(|given| {
            let [word, value] = given else {
                return Err(usage());
            };
            Verb::Check
                .flag(word)
                .map(|flag| Setting::given(flag, value))
                .ok_or_else(usage)
        }),
    )?;
    settings.suit(locations, &locations.join(" "))?;
    Ok(Targets {
        locations: locations
            .iter()
            .map(|&location| location.to_owned())
            .collect(),
        endpoint: settings.endpoint.value,
        max_decode_pixels: settings.max_decode_pixels,
        store_timeout: settings.store_timeout.value,
    })
}

/// Whether one of `locations` is in an object store of a kind that `wanted`
/// takes.
///
/// # Errors
///
/// One is the address of no object store this server reads.
fn some_is_in(locations: &[&str], wanted: fn(StoreKind) -> bool) -> Result<bool, String> {
    let kinds = locations
        .iter()
        .map(|location| store_kind(location))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(kinds.into_iter().flatten().any(wanted))
}

/// Refuse the endpoint that `name` gave where none of `locations` is in S3.
/// `given` is how the command line has them.
///
/// # Errors
///
/// That refusal, or as [`some_is_in`].
fn needs_s3(name: &str, locations: &[&str], given: &str) -> Result<(), String> {
    if some_is_in(locations, |kind| kind == StoreKind::S3)? {
        Ok(())
    } else {
        Err(format!("{name} is for an S3 root, not {given}"))
    }
}

/// Refuse the setting that `name` gave where none of `locations` is in an
/// object store. `given` is how the command line has them.
///
/// # Errors
///
/// That refusal, or as [`some_is_in`].
fn needs_a_store(name: &str, locations: &[&str], given: &str) -> Result<(), String> {
    if some_is_in(locations, |_| true)? {
        Ok(())
    } else {
        Err(format!("{name} is for an object-store root, not {given}"))
    }
}

/// One setting, as a variable or the command line gives it.
struct Setting {
    /// The flag it is a value of.
    flag: Flag,
    /// What gave the value, for a message: the flag, or its variable.
    name: String,
    /// The value, not yet judged.
    value: String,
}

impl Setting {
    /// What the command line sets `flag` to.
    fn given(flag: Flag, value: &str) -> Self {
        Self {
            flag,
            name: flag.name().to_owned(),
            value: value.to_owned(),
        }
    }
}

/// The setting the variable of `flag` gives, if it is set.
///
/// # Errors
///
/// The variable is not UTF-8; the message names it.
fn from_variable(
    flag: Flag,
    variable: impl Fn(&str) -> Result<String, VarError>,
) -> Option<Result<Setting, String>> {
    let name = flag.variable();
    match variable(&name) {
        Ok(value) => Some(Ok(Setting { flag, name, value })),
        Err(VarError::NotPresent) => None,
        Err(cause @ VarError::NotUnicode(_)) => Some(Err(format!("{name}: {cause}"))),
    }
}

/// The setting the next flag of `serve` gives, if there is one.
///
/// # Errors
///
/// The flag has no value, or `serve` takes no such flag.
fn from_flag<'args>(
    rest: &mut impl Iterator<Item = &'args str>,
) -> Option<Result<Setting, String>> {
    let word = rest.next()?;
    let Some(value) = rest.next() else {
        return Some(Err(format!("{word} needs a value")));
    };
    Some(
        Verb::Serve
            .flag(word)
            .map(|flag| Setting::given(flag, value))
            .ok_or_else(|| format!("unknown flag {word}\n{}", usage())),
    )
}

/// Whether `text` can be the first segment of an identifier.
fn is_name(text: &str) -> bool {
    Identifier::from_decoded(text.to_owned()).is_ok_and(|id| id.split_first().is_none())
}

/// Parse the roots of `serve`: a location alone, or `name=location` for
/// each.
///
/// # Errors
///
/// There is no root, two have one name, one of several has none, or one
/// that is given with a name is also a path that exists.
fn parse_roots<'args>(
    given: impl Iterator<Item = &'args str>,
    exists: impl Fn(&Path) -> bool,
) -> Result<Roots<String>, String> {
    let mut unnamed = Vec::new();
    let mut named = BTreeMap::new();
    for root in given {
        match root.split_once('=') {
            Some((name, location)) if is_name(name) => {
                if exists(Path::new(root)) {
                    return Err(format!(
                        "{root} is a path that exists, and also gives a root the name {name}: \
                         write ./{root} for the path"
                    ));
                }
                if named.insert(name.to_owned(), location.to_owned()).is_some() {
                    return Err(format!("two roots are named {name}"));
                }
            }
            _ => unnamed.push(root),
        }
    }
    match *unnamed {
        [] if named.is_empty() => Err(format!("serve needs a root\n{}", usage())),
        [] => Ok(Roots::Named(named)),
        [location] if named.is_empty() => Ok(Roots::One(location.to_owned())),
        [location, ..] => Err(format!(
            "{location} needs a name, as <name>={location}: it is not the only root"
        )),
    }
}

/// Parse what follows `serve`: the roots, then flags in any order. The
/// variables that are set are read as flags given before those.
///
/// # Errors
///
/// As [`parse_args`].
fn parse_serve<'args>(
    args: impl Iterator<Item = &'args str>,
    variable: impl Fn(&str) -> Result<String, VarError>,
    exists: impl Fn(&Path) -> bool,
) -> Result<Config, String> {
    let mut rest = args.peekable();
    let given = iter::from_fn(|| rest.next_if(|arg| !arg.starts_with("--")));
    let roots = parse_roots(given, exists)?;
    let settings = Settings::of(
        Verb::Serve,
        variable,
        iter::from_fn(|| from_flag(&mut rest)),
    )?;
    let locations: Vec<&str> = match &roots {
        Roots::One(location) => vec![location],
        Roots::Named(named) => named.values().map(String::as_str).collect(),
    };
    settings.suit(&locations, &roots.to_string())?;
    let pool = settings.pool()?;
    Ok(Config {
        roots,
        bind: settings.bind,
        max_width: settings.max_width,
        max_height: settings.max_height,
        max_area: settings.max_area,
        jpeg_quality: settings.jpeg_quality,
        pool,
        public_base: settings.public_base,
        endpoint: settings.endpoint.value,
        source_cache: settings.source_cache.value,
        cache_max_age: settings.cache_max_age,
        drain_timeout: settings.drain_timeout,
        max_decode_pixels: settings.max_decode_pixels,
        log_format: settings.log_format,
        idle_timeout: settings.idle_timeout,
        store_timeout: settings.store_timeout.value,
    })
}

/// Parse the value `name` gives.
///
/// # Errors
///
/// The value is not a `T`; the message starts with `name`, a flag or a
/// variable.
fn parse_value<T>(name: &str, value: &str) -> Result<T, String>
where
    T: FromStr<Err: Display>,
{
    value.parse().map_err(|err| format!("{name}: {err}"))
}

/// Parse the whole number of seconds `name` gives.
///
/// # Errors
///
/// As [`parse_value`].
fn parse_seconds(name: &str, value: &str) -> Result<Duration, String> {
    parse_value(name, value).map(Duration::from_secs)
}

/// Parse the whole number of seconds `name` gives, which is 1 or more.
///
/// It has 32 bits, about 136 years, so that a deadline this far from now is a
/// time the clock can hold: adding a longer one to it panics.
///
/// # Errors
///
/// As [`parse_value`].
fn parse_seconds_from_one(name: &str, value: &str) -> Result<Duration, String> {
    parse_value::<NonZero<u32>>(name, value)
        .map(|seconds| Duration::from_secs(NonZero::<u64>::from(seconds).get()))
}

/// `iiif-server --version`: the version, plus the build revision when the
/// release pipeline injected one.
fn version_line(revision: &str) -> String {
    if revision == "unknown" {
        format!("iiif-server {}", crate::VERSION)
    } else {
        format!("iiif-server {} ({revision})", crate::VERSION)
    }
}

/// `iiif-server healthcheck [ADDR]`: exit 0 when the server at `addr`
/// answers `/healthz` with 200 within `limit`. Why it did not is written to
/// `err`.
///
/// # Errors
///
/// `err` refuses the line.
fn run_healthcheck<E>(addr: SocketAddr, limit: Duration, err: &mut E) -> io::Result<ExitCode>
where
    E: Write,
{
    match await_health(addr, limit) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(message) => {
            writeln!(err, "healthcheck: {message}")?;
            Ok(ExitCode::FAILURE)
        }
    }
}

/// Run [`probe_health`] to its end, or to `limit`.
///
/// # Errors
///
/// As [`probe_health`], or a message that no answer came in time or that
/// the runtime did not start.
fn await_health(addr: SocketAddr, limit: Duration) -> Result<(), String> {
    // A current-thread runtime: one socket, one request, no pool.
    let runtime = runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("runtime startup failed: {err}"))?;
    // The timer has to be constructed inside the runtime, not handed to
    // block_on ready-made — `Sleep::new` needs the reactor to exist.
    let probe = async move { timeout(limit, probe_health(addr)).await };
    runtime
        .block_on(probe)
        .map_err(|_elapsed| format!("no answer from {addr} within {limit:?}"))?
}

/// One HTTP/1.1 GET of `/healthz` over a raw socket, no client dependency.
///
/// The image is `FROM scratch` — there is no shell and no curl to call, so
/// the binary probes itself.
///
/// # Errors
///
/// A message describing why the probe failed: no connection, a broken
/// exchange, or a status line that is not 200.
async fn probe_health(addr: SocketAddr) -> Result<(), String> {
    let mut stream = TcpStream::connect(addr)
        .await
        .map_err(|err| format!("connect {addr}: {err}"))?;
    let request = format!(
        "GET /healthz HTTP/1.1\r\nHost: {addr}\r\nUser-Agent: iiif-server-healthcheck\r\n\
        Connection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|err| format!("write {addr}: {err}"))?;
    // The status line is all that matters, and it arrives first; read until
    // the end of it rather than draining a body we will not look at.
    let mut status_line = Vec::new();
    BufReader::new(stream.take(STATUS_LINE_LIMIT))
        .read_until(b'\n', &mut status_line)
        .await
        .map_err(|err| format!("read {addr}: {err}"))?;
    // "HTTP/1.1 200 OK" — the code is the second token.
    match String::from_utf8_lossy(&status_line)
        .split_whitespace()
        .nth(1)
    {
        Some("200") => Ok(()),
        Some(other) => Err(format!("/healthz answered {other}")),
        None => Err("no status line in response".to_owned()),
    }
}

/// `iiif-server check <root>...`: master inspection — the operator tool that
/// turns serving-time surprises into setup-time advice.
///
/// # Errors
///
/// As [`inspect`].
fn run_check<O, E>(targets: &Targets, out: &mut O, err: &mut E) -> io::Result<ExitCode>
where
    O: Write,
    E: Write,
{
    // Started for the first target in a store, and kept to the end: what
    // reads an object needs it.
    let mut runtime = None;
    let places = match places(targets, &mut runtime) {
        Ok(places) => places,
        Err(message) => {
            writeln!(err, "{message}")?;
            return Ok(ExitCode::FAILURE);
        }
    };
    let tally = inspect(places, targets.max_decode_pixels, out, err)?;
    Ok(if tally.failures == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Where `targets` are. One in an object store starts `runtime`, and local
/// ones alone leave it.
///
/// # Errors
///
/// One is the address of no object store this server reads, or a client of
/// that store cannot be built, or the runtime does not start.
fn places(targets: &Targets, runtime: &mut Option<Runtime>) -> Result<Vec<Place>, String> {
    let cache = Arc::new(BlockCache::new(DEFAULT_SOURCE_CACHE));
    targets
        .locations
        .iter()
        .map(|location| {
            if store_kind(location)?.is_none() {
                return Ok(Place::Disk(PathBuf::from(location)));
            }
            let root = ObjectRoot::new(
                location,
                targets.endpoint.as_deref(),
                targets.store_timeout,
                Arc::clone(&cache),
            )?;
            let started = match runtime {
                Some(started) => started,
                // The walk is on this thread, and a store's requests on
                // another: a runtime with no thread of its own would stand
                // still while the walk waits for them.
                None => runtime.insert(
                    runtime::Builder::new_multi_thread()
                        .worker_threads(1)
                        .enable_all()
                        .build()
                        .map_err(|cause| format!("runtime startup failed: {cause}"))?,
                ),
            };
            Ok(Place::Store(
                root.folder(),
                Arc::new(Store {
                    address: location.trim_end_matches('/').to_owned(),
                    root,
                    runtime: started.handle().clone(),
                }),
            ))
        })
        .collect()
}

/// An object store that `check` was given the address of.
struct Store {
    /// The address, with no slash at its end.
    address: String,
    /// What is under it.
    root: ObjectRoot,
    /// Where its requests run.
    runtime: Handle,
}

/// A file or a directory, wherever it is kept.
enum Place {
    /// On the local disk.
    Disk(PathBuf),
    /// An object or a folder of a store.
    Store(ObjectEntry, Arc<Store>),
}

/// What a decoder reads a master from.
trait Stored: Read + Seek + Send {}

impl<R> Stored for R where R: Read + Seek + Send {}

/// The path, or the address, that a line of `check` starts with.
impl Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disk(path) => path.display().fmt(f),
            Self::Store(entry, store) => {
                f.write_str(&store.address)?;
                let key = store.root.key_of(entry);
                if key.is_empty() {
                    Ok(())
                } else {
                    write!(f, "/{key}")
                }
            }
        }
    }
}

impl Place {
    /// What no other place shares: the real path, or the address. A folder's
    /// ends with a slash, since a store can hold an object of the same name.
    ///
    /// # Errors
    ///
    /// The path names nothing.
    fn identity(&self) -> io::Result<OsString> {
        match self {
            Self::Disk(path) => fs::canonicalize(path).map(PathBuf::into_os_string),
            Self::Store(entry, _) if entry.is_folder() => Ok(format!("{self}/").into()),
            Self::Store(..) => Ok(self.to_string().into()),
        }
    }

    /// The places directly in this one, in name order, or `None` where it is
    /// no directory.
    ///
    /// # Errors
    ///
    /// The directory cannot be read, or its listing fails part-way: what to
    /// tell the operator.
    fn children(&self) -> Option<Result<Vec<Self>, String>> {
        match self {
            Self::Disk(path) => path.is_dir().then(|| {
                let children = children(path).map_err(unreadable)?;
                Ok(children.into_iter().map(Self::Disk).collect())
            }),
            Self::Store(entry, store) => entry.is_folder().then(|| {
                let children = store.runtime.block_on(store.root.list(entry)).map_err(
                    |refusal| match refusal {
                        ListError::UnnamedKey(cause) => format!(
                            "the masters in it and below it were not inspected, and each can be \
                             checked by its own address: {cause}"
                        ),
                        other @ (ListError::Io(_) | _) => unreadable(other),
                    },
                )?;
                Ok(children
                    .into_iter()
                    .map(|child| Self::Store(child, Arc::clone(store)))
                    .collect())
            }),
        }
    }

    /// The file or the object here, found as the server finds it.
    ///
    /// # Errors
    ///
    /// It cannot be opened as a regular file or found as an object.
    fn reader(&self) -> Result<Box<dyn Stored>, SourceError> {
        Ok(match self {
            Self::Disk(path) => Box::new(LocalFile::open(path)?.into_std_file()),
            Self::Store(entry, store) => Box::new(store.runtime.block_on(store.root.open(entry))?),
        })
    }
}

/// What `check` counted; its display is the command's last line.
#[derive(Debug, Default)]
struct Tally {
    /// Paths tried as masters.
    checked: u32,
    /// Paths that are not servable masters, or have a page that is none, and
    /// unreadable directories.
    failures: u32,
}

impl Display for Tally {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "checked {} file(s), {} rejected",
            self.checked, self.failures
        )
    }
}

/// Decode an `opened` master where any request would decode it whole.
///
/// # Errors
///
/// It is not a servable master, or its image data does not decode.
fn vet(opened: Result<Box<dyn Master>, CodecError>) -> Result<Box<dyn Master>, Box<dyn Error>> {
    let mut master = opened?;
    let region = match master.kind() {
        // Any request decodes such a master whole: the smallest, one pixel,
        // finds what every other would.
        MasterKind::Jpeg
        | MasterKind::Png
        | MasterKind::Gif
        | MasterKind::Webp
        | MasterKind::Bmp
        | MasterKind::Pnm => Some("0,0,1,1"),
        // A request decodes its own region, and the whole may take more than a
        // decode may hold.
        MasterKind::JpegXl => Some("full"),
        MasterKind::Tiff
        | MasterKind::Jp2
        | MasterKind::Jph
        | MasterKind::Jpeg2000Codestream
        | MasterKind::Htj2kCodestream => None,
    };
    if let Some(asked) = region {
        let request = ImageRequest::parse(&format!("{asked}/max/0/default.png"))?;
        let limits = Limits::new(
            NonZero::<u32>::MIN,
            NonZero::<u32>::MIN,
            NonZero::<u64>::MIN,
        );
        let (width, height) = master.dimensions();
        let plan = evaluate(&request, width, height, master.layout(), limits)?;
        execute(master.as_mut(), &plan, JpegQuality::DEFAULT)?;
    }
    Ok(master)
}

/// The file or the object at `place`, and how many pages it has.
///
/// # Errors
///
/// As [`Place::reader`], or its pages cannot be told apart.
fn counted(place: &Place) -> Result<(Box<dyn Stored>, NonZeroU32), Box<dyn Error>> {
    let mut reader = place.reader()?;
    let count = count_pages(&mut reader)?;
    Ok((reader, count))
}

/// Write a verdict on each of the `count` pages of the file at `place`, its
/// colours converted by `engine`, under the name it is asked for by. Gives
/// whether every one is served.
///
/// # Errors
///
/// `out` refuses a line.
fn judge_pages<O>(
    place: &Place,
    count: NonZeroU32,
    engine: &Engine,
    out: &mut O,
) -> io::Result<bool>
where
    O: Write,
{
    let mut is_served = true;
    for page in NonZeroU32::MIN..=count {
        let vetted = place
            .reader()
            .map_err(Into::into)
            .and_then(|reader| vet(open_page(reader, page, engine)));
        is_served &= write_verdict(format_args!("{place}/{page}"), vetted, out)?;
    }
    Ok(is_served)
}

/// Write what was found of the master `name` to `out`, and the advice it
/// carries. Gives whether it is served.
///
/// # Errors
///
/// `out` refuses a line.
fn write_verdict<O>(
    name: impl Display,
    vetted: Result<Box<dyn Master>, Box<dyn Error>>,
    out: &mut O,
) -> io::Result<bool>
where
    O: Write,
{
    let master = match vetted {
        Ok(master) => master,
        Err(cause) => {
            writeln!(out, "{name}: REJECTED — {}", in_one_line(cause))?;
            return Ok(false);
        }
    };
    let (width, height) = master.dimensions();
    let structure = master.describe().tiles.first().map_or_else(
        || "untiled".to_owned(),
        |base| {
            format!(
                "{}px tiles, scale factors {:?}",
                base.width, base.scale_factors
            )
        },
    );
    writeln!(out, "{name}: OK — {width}×{height}, {structure}")?;
    if let Some(stated) = master.orientation() {
        writeln!(out, "  orientation: {}, stored turned", stated.value())?;
    }
    if let Some(followed) = master.colour() {
        writeln!(out, "  colour: {followed}")?;
    }
    for advisory in master.advisories() {
        writeln!(out, "  advice: {advisory}")?;
    }
    Ok(true)
}

/// What to say of a directory that `cause` kept from being listed.
fn unreadable(cause: impl Display) -> String {
    format!("unreadable directory: {cause}")
}

/// `cause` as the end of one line. An object store's error quotes the answer
/// it got, which has lines of its own.
fn in_one_line(cause: impl Display) -> String {
    let said = cause.to_string();
    said.lines().collect::<Vec<_>>().join(" ")
}

/// The entries of the directory at `path`, in name order.
///
/// # Errors
///
/// The directory cannot be read, or its listing fails part-way.
fn children(path: &Path) -> io::Result<Vec<PathBuf>> {
    in_name_order(fs::read_dir(path)?.map(|listed| listed.map(|entry| entry.path())))
}

/// The paths `entries` lists, sorted. A listing is whole, or it is a failure.
///
/// # Errors
///
/// The first entry that could not be read.
fn in_name_order(entries: impl Iterator<Item = io::Result<PathBuf>>) -> io::Result<Vec<PathBuf>> {
    let mut paths = entries.collect::<io::Result<Vec<_>>>()?;
    paths.sort_unstable();
    Ok(paths)
}

/// Inspect each of `places`, or every file under it, writing a verdict for
/// each file, opened under `ceiling`, to `out`, or for each page of a file of
/// several, and then the tally. A directory that cannot be read is written to
/// `err`.
///
/// One walk takes the places in the order given, on the disk or in a store.
/// It is depth first and in name order below each, and follows links, so what
/// it walks is a graph: a real path is taken once, under the name it is first
/// reached by, and any arrangement of links ends.
///
/// # Errors
///
/// `out` or `err` refuses a line.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "counters over a directory listing."
)]
fn inspect<O, E>(
    places: Vec<Place>,
    ceiling: NonZero<u64>,
    out: &mut O,
    err: &mut E,
) -> io::Result<Tally>
where
    O: Write,
    E: Write,
{
    let engine = Engine::default();
    let mut tally = Tally::default();
    let mut taken = HashSet::new();
    // The last one is the next one walked.
    let mut walk: Vec<_> = places.into_iter().rev().collect();
    while let Some(place) = walk.pop() {
        let identity = place.identity();
        if let Ok(own) = &identity {
            if !taken.insert(own.clone()) {
                continue;
            }
            match place.children() {
                Some(Ok(children)) => {
                    walk.extend(children.into_iter().rev());
                    continue;
                }
                Some(Err(cause)) => {
                    writeln!(err, "{place}: {}", in_one_line(cause))?;
                    tally.failures += 1;
                    continue;
                }
                None => {}
            }
        }
        tally.checked += 1;
        let is_served = match identity.map_err(Into::into).and_then(|_| counted(&place)) {
            Ok((reader, NonZeroU32::MIN)) => {
                write_verdict(&place, vet(open_master(reader, ceiling, &engine)), out)?
            }
            Ok((_, count)) => judge_pages(&place, count, &engine, out)?,
            Err(cause) => write_verdict(&place, Err(cause), out)?,
        };
        if !is_served {
            tally.failures += 1;
        }
    }
    writeln!(out, "{tally}")?;
    Ok(tally)
}

#[cfg(test)]
#[path = "../tests/support/unread_first.rs"]
mod unread_first;

#[cfg(test)]
mod tests {
    use std::{
        net::{self, TcpListener},
        process,
    };

    use iiif_core::codec::Advice;
    use iiif_harness::{link, local::CLOSED, repository};
    use tempfile::TempDir;
    use tokio::sync::Semaphore;

    #[cfg(unix)]
    use self::unix::not_unicode;
    #[cfg(windows)]
    use self::windows::not_unicode;
    use super::*;
    use unread_first::{UNREAD_FIRST, with_an_unread_first};

    /// A master `check` accepts, as a path in the repository.
    const MASTER: &str = "tests/fixtures/rgb_pyramid.tif";

    /// Open the master at `path`, as `check` does.
    ///
    /// # Errors
    ///
    /// As [`Place::reader`], or it is not a servable master.
    fn open(path: &Path) -> Result<Box<dyn Master>, Box<dyn Error>> {
        open_under(path, DEFAULT_MAX_DECODE_PIXELS)
    }

    /// [`open`], under this `ceiling`.
    ///
    /// # Errors
    ///
    /// As [`open`].
    fn open_under(path: &Path, ceiling: NonZero<u64>) -> Result<Box<dyn Master>, Box<dyn Error>> {
        let reader = Place::Disk(path.to_path_buf()).reader()?;
        Ok(open_master(reader, ceiling, &Engine::default())?)
    }

    /// The arguments of a literal command line.
    fn owned(args: &[&str]) -> Vec<String> {
        args.iter().map(|&arg| arg.to_owned()).collect()
    }

    /// A lookup over a list of variables, for the process's environment.
    fn environment(variables: &[(&str, &str)]) -> impl Fn(&str) -> Result<String, VarError> {
        |name| {
            variables
                .iter()
                .find(|(set, _)| *set == name)
                .map(|(_, value)| (*value).to_owned())
                .ok_or(VarError::NotPresent)
        }
    }

    /// [`parse_args`] of a literal command line, where no variable is set.
    ///
    /// # Errors
    ///
    /// As [`parse_args`].
    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_with(args, &[])
    }

    /// [`parse_args`] of a literal command line, where `variables` are set.
    ///
    /// # Errors
    ///
    /// As [`parse_args`].
    fn parse_with(args: &[&str], variables: &[(&str, &str)]) -> Result<Command, String> {
        parse_args(&owned(args), environment(variables), |_| false)
    }

    /// How [`run`] ends for a literal command line, and what it writes to
    /// the output and to the error stream.
    fn ran(args: &[&str]) -> (ControlFlow<ExitCode, Config>, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let end = run(
            &owned(args),
            environment(&[]),
            |_| false,
            &mut out,
            &mut err,
        );
        let [printed, reported] =
            [out, err].map(|bytes| String::from_utf8(bytes).expect("the lines are UTF-8"));
        (end, printed, reported)
    }

    /// [`ran`] of `healthcheck` against `addr`.
    fn probed(addr: SocketAddr) -> (ControlFlow<ExitCode, Config>, String, String) {
        ran(&["healthcheck", &addr.to_string()])
    }

    /// [`ran`] of `check` for `paths`.
    fn checked(paths: &[&Path]) -> (ControlFlow<ExitCode, Config>, String, String) {
        let given = paths
            .iter()
            .map(|path| path.to_str().expect("a UTF-8 path"));
        ran(&iter::once("check").chain(given).collect::<Vec<_>>())
    }

    /// A pool the server can run with.
    fn pool(workers: usize, queue_depth: usize) -> Pool {
        Pool::new(
            (NonZero::new(workers).expect("not zero"), "--workers"),
            (queue_depth, "--queue-depth"),
        )
        .expect("within the ceiling")
    }

    /// The workers of a server that is not told how many.
    fn default_workers() -> usize {
        thread::available_parallelism().map_or(4, NonZero::get)
    }

    /// What `serve root` means when no flag is given.
    fn defaults(root: &str) -> Config {
        Config {
            roots: Roots::One(root.to_owned()),
            bind: SocketAddr::from(([127, 0, 0, 1], 6363)),
            max_width: NonZero::new(8192).expect("not zero"),
            max_height: NonZero::new(8192).expect("not zero"),
            max_area: NonZero::new(32 * 1024 * 1024).expect("not zero"),
            jpeg_quality: JpegQuality::new(85).expect("the encoder has it"),
            pool: pool(default_workers(), 64),
            public_base: None,
            endpoint: None,
            source_cache: 0x1000_0000,
            cache_max_age: Duration::from_secs(3600),
            drain_timeout: Duration::from_secs(8),
            max_decode_pixels: DEFAULT_MAX_DECODE_PIXELS,
            log_format: LogFormat::Text,
            idle_timeout: Duration::from_secs(75),
            store_timeout: Duration::from_secs(30),
        }
    }

    /// What `check locations` means when no flag is given.
    fn targets(locations: &[&str]) -> Targets {
        Targets {
            locations: owned(locations),
            endpoint: None,
            max_decode_pixels: DEFAULT_MAX_DECODE_PIXELS,
            store_timeout: Duration::from_secs(30),
        }
    }

    /// What `serve` means for named `roots` when no flag is given.
    fn named(roots: &[(&str, &str)]) -> Config {
        let locations = roots
            .iter()
            .map(|&(name, location)| (name.to_owned(), location.to_owned()))
            .collect();
        Config {
            roots: Roots::Named(locations),
            ..defaults("")
        }
    }

    /// One-shot server that answers whatever status line it is given. Returns
    /// the address it bound, so the test never guesses a free port.
    ///
    /// # Errors
    ///
    /// No ephemeral port can be bound.
    fn canned_response(response: &'static str) -> io::Result<SocketAddr> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let addr = listener.local_addr()?;
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut scratch = [0_u8; 512];
                drop(stream.read(&mut scratch));
                drop(stream.write_all(response.as_bytes()));
            }
        });
        Ok(addr)
    }

    /// The lines `check` writes for `paths`, which are all on the output.
    fn printed(paths: &[&Path]) -> Vec<String> {
        let (_, out, err) = checked(paths);
        assert_eq!(err, "");
        out.lines().map(str::to_owned).collect()
    }

    /// The line of a copy of [`MASTER`] at `path`.
    fn accepted(path: &Path) -> String {
        format!(
            "{}: OK — 1024×768, 256px tiles, scale factors [1, 2, 4]",
            path.display()
        )
    }

    /// The line of a path that is no servable master, and why.
    fn rejected<E>(path: &Path, why: E) -> String
    where
        E: Display,
    {
        format!("{}: REJECTED — {why}", path.display())
    }

    #[test]
    fn version_and_help_have_a_long_and_a_short_form() {
        for flag in ["--version", "-V"] {
            assert_eq!(parse(&[flag]), Ok(Command::Version), "{flag}");
        }
        for flag in ["--help", "-h"] {
            assert_eq!(parse(&[flag]), Ok(Command::Help), "{flag}");
        }
    }

    #[test]
    fn healthcheck_takes_an_optional_address() {
        assert_eq!(
            parse(&["healthcheck"]),
            Ok(Command::Healthcheck(SocketAddr::from((
                [127, 0, 0, 1],
                6363
            ))))
        );
        assert_eq!(
            parse(&["healthcheck", "10.0.0.7:80"]),
            Ok(Command::Healthcheck(SocketAddr::from(([10, 0, 0, 7], 80))))
        );
        assert_eq!(
            parse(&["healthcheck", "localhost"]),
            Err("healthcheck: localhost: invalid socket address syntax".to_owned())
        );
    }

    #[test]
    fn check_takes_one_path_or_more() {
        for paths in [&["images"][..], &["b", "a", "b"], &["./--name", "-"]] {
            assert_eq!(
                parse(&[&["check"], paths].concat()),
                Ok(Command::Check(targets(paths))),
                "{paths:?}"
            );
        }
    }

    #[test]
    fn check_takes_an_endpoint_for_an_s3_address() {
        const URL: &str = "http://127.0.0.1:9000";
        let root = "s3://bucket/prefix";
        let with = |endpoint: &str| {
            Ok(Command::Check(Targets {
                endpoint: Some(endpoint.to_owned()),
                ..targets(&["images", root])
            }))
        };
        let variable = [("IIIF_SERVER_ENDPOINT", "http://127.0.0.1:1")];
        assert_eq!(
            parse(&["check", "images", root, "--endpoint", URL]),
            with(URL)
        );
        assert_eq!(
            parse_with(&["check", "images", root], &variable),
            with("http://127.0.0.1:1")
        );
        assert_eq!(
            parse_with(&["check", "images", root, "--endpoint", URL], &variable),
            with(URL)
        );
    }

    #[test]
    fn check_takes_a_ceiling_on_the_pixels_of_a_master() {
        let variable = [("IIIF_SERVER_MAX_DECODE_PIXELS", "200")];
        let flag = ["--max-decode-pixels", "100"];
        for (flags, variables, ceiling) in [
            (&flag[..], &[][..], 100),
            (&[], &variable, 200),
            (&flag, &variable, 100),
        ] {
            assert_eq!(
                parse_with(&[&["check", "images"], flags].concat(), variables),
                Ok(Command::Check(Targets {
                    max_decode_pixels: NonZero::new(ceiling).expect("not zero"),
                    ..targets(&["images"])
                })),
                "{flags:?} {variables:?}"
            );
        }
        for (value, reason) in [
            ("x", "invalid digit found in string"),
            ("0", "number would be zero for non-zero type"),
        ] {
            assert_eq!(
                parse(&["check", "images", "--max-decode-pixels", value]),
                Err(format!("--max-decode-pixels: {reason}"))
            );
        }
    }

    #[test]
    fn the_flags_of_check_are_taken_in_any_order() {
        const URL: &str = "http://127.0.0.1:9000";
        let endpoint = ["--endpoint", URL];
        let ceiling = ["--max-decode-pixels", "100"];
        let timeout = ["--store-timeout", "5"];
        for flags in [[endpoint, ceiling, timeout], [timeout, ceiling, endpoint]] {
            assert_eq!(
                parse(&[&["check", "s3://a"], flags.as_flattened()].concat()),
                Ok(Command::Check(Targets {
                    endpoint: Some(URL.to_owned()),
                    max_decode_pixels: NonZero::new(100).expect("not zero"),
                    store_timeout: Duration::from_secs(5),
                    ..targets(&["s3://a"])
                })),
                "{flags:?}"
            );
        }
    }

    #[test]
    fn check_takes_a_store_timeout_for_an_address_in_a_store() {
        let variable = [("IIIF_SERVER_STORE_TIMEOUT", "6")];
        let flag = ["--store-timeout", "5"];
        for root in [
            "s3://bucket/prefix",
            "gs://bucket/prefix",
            "az://container/prefix",
        ] {
            for (flags, variables, seconds) in [
                (&flag[..], &[][..], 5),
                (&[], &variable, 6),
                (&flag, &variable, 5),
            ] {
                assert_eq!(
                    parse_with(&[&["check", "images", root], flags].concat(), variables),
                    Ok(Command::Check(Targets {
                        store_timeout: Duration::from_secs(seconds),
                        ..targets(&["images", root])
                    })),
                    "{root} {flags:?} {variables:?}"
                );
            }
        }
        assert_eq!(
            parse(&["check", "s3://a", "--store-timeout", "0"]),
            Err("--store-timeout: number would be zero for non-zero type".to_owned())
        );
        assert_eq!(
            parse(&[&["check", "a", "b"], &flag[..]].concat()),
            Err("--store-timeout is for an object-store root, not a b".to_owned())
        );
    }

    /// The fixture is 512×384, which is 196,608 pixels.
    #[test]
    fn check_rejects_a_plain_master_past_the_ceiling_it_is_given() {
        let path = repository("tests/fixtures/rgb_plain.png");
        let master = path.to_str().expect("a UTF-8 path");
        let under = |ceiling| ran(&["check", master, "--max-decode-pixels", ceiling]);
        assert_eq!(
            under("196608"),
            (
                ControlFlow::Break(ExitCode::SUCCESS),
                format!("{master}: OK — 512×384, untiled\nchecked 1 file(s), 0 rejected\n"),
                String::new()
            )
        );
        let why = open_under(&path, NonZero::new(196_607).expect("not zero"))
            .err()
            .expect("it is past the ceiling");
        assert_eq!(
            under("196607"),
            (
                ControlFlow::Break(ExitCode::FAILURE),
                format!("{}\nchecked 1 file(s), 1 rejected\n", rejected(&path, why)),
                String::new()
            )
        );
    }

    /// A small request of it would be served, and one for the whole would not.
    #[test]
    fn check_rejects_a_jpeg_xl_whose_whole_picture_passes_the_ceiling() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path().join("large.jxl");
        // One thread, as every JPEG XL of a test is saved.
        let vips = |operation: &str, input: &Path, output: &Path, option: &str| {
            let ran = process::Command::new("vips")
                .args([operation, "--vips-concurrency=1"])
                .args([input, output])
                .arg(option)
                .status()
                .expect("vips runs");
            assert!(ran.success(), "{operation}: {ran}");
        };
        let large = root.path().join("large.v");
        vips(
            "resize",
            &repository("tests/fixtures/rgb_plain.png"),
            &large,
            "4",
        );
        vips("jxlsave", &large, &path, "--effort=3");
        let master = path.to_str().expect("a UTF-8 path");
        let under = |ceiling| ran(&["check", master, "--max-decode-pixels", ceiling]).1;
        assert_eq!(
            under("16777216"),
            format!(
                "{master}: REJECTED — limit exceeded: decoding this JPEG XL takes more memory \
                 than the whole-decode ceiling of 16777216 pixels stands for; masters this large \
                 must be pyramidal \u{2014} make a pyramid from its source\n\
                 checked 1 file(s), 1 rejected\n"
            )
        );
        let accepted = under("268435456");
        assert!(
            accepted.ends_with("checked 1 file(s), 0 rejected\n"),
            "{accepted}"
        );
    }

    #[test]
    fn check_refuses_an_endpoint_beside_no_s3_address() {
        let locations = ["check", "images", "gs://bucket"];
        assert_eq!(
            parse(&[&locations[..], &["--endpoint", "http://127.0.0.1:9000"]].concat()),
            Err("--endpoint is for an S3 root, not images gs://bucket".to_owned())
        );
        assert_eq!(
            parse_with(
                &locations,
                &[("IIIF_SERVER_ENDPOINT", "http://127.0.0.1:9000")]
            ),
            Err("IIIF_SERVER_ENDPOINT is for an S3 root, not images gs://bucket".to_owned())
        );
    }

    #[test]
    fn check_refuses_an_address_of_no_store_it_reads() {
        assert_eq!(
            ran(&["check", "ftp://host/masters"]),
            (
                ControlFlow::Break(ExitCode::FAILURE),
                String::new(),
                format!(
                    "{}\n",
                    store_kind("ftp://host/masters").expect_err("no such store")
                )
            )
        );
    }

    #[test]
    fn a_cause_of_several_lines_is_said_in_one() {
        assert_eq!(
            in_one_line("403 Forbidden: <?xml version=\"1.0\"?>\n<Error>\n</Error>"),
            "403 Forbidden: <?xml version=\"1.0\"?> <Error> </Error>"
        );
    }

    #[test]
    fn a_local_path_starts_no_runtime() {
        let mut started = None;
        places(&targets(&["images"]), &mut started).expect("a path is a place");
        assert!(started.is_none(), "a runtime for a directory");
        places(&targets(&["s3://bucket"]), &mut started).expect("an address is a place");
        assert!(started.is_some(), "no runtime for a store");
    }

    #[test]
    fn serve_needs_only_a_root() {
        assert_eq!(
            parse(&["serve", "images"]),
            Ok(Command::Serve(defaults("images")))
        );
    }

    #[test]
    fn serve_takes_one_root_or_named_ones() {
        for root in [
            "./a=b",
            "s3://bucket/x=y",
            "=b",
            ".=b",
            "..=b",
            r"a\b=.",
            "a\tb=.",
        ] {
            assert_eq!(parse(&["serve", root]), Ok(Command::Serve(defaults(root))));
        }
        let maps = ("maps", "./maps");
        for (args, roots) in [
            (&["serve", "maps=./maps"][..], &[maps][..]),
            (
                &["serve", "maps=./maps", "photos=s3://bucket/p"],
                &[maps, ("photos", "s3://bucket/p")],
            ),
            // The first `=` ends the name.
            (&["serve", "a=b=c"], &[("a", "b=c")]),
            (&["serve", "a%b=c"], &[("a%b", "c")]),
        ] {
            assert_eq!(parse(args), Ok(Command::Serve(named(roots))), "{args:?}");
        }
        assert_eq!(
            parse(&["serve", "maps=./maps", "a=b", "--max-width", "100"]),
            Ok(Command::Serve(Config {
                max_width: NonZero::new(100).expect("not zero"),
                ..named(&[maps, ("a", "b")])
            }))
        );
        let no_root = format!("serve needs a root\n{}", usage());
        let nameless = "./b needs a name, as <name>=./b: it is not the only root";
        for (args, refusal) in [
            (&["serve"][..], no_root.as_str()),
            (&["serve", "--max-width", "100"], &no_root),
            (&["serve", "a=./a", "./b"], nameless),
            (&["serve", "./b", "a=./a"], nameless),
            (&["serve", "./b", "./c"], nameless),
            (&["serve", "a=./a", "a=./b"], "two roots are named a"),
        ] {
            assert_eq!(parse(args), Err(refusal.to_owned()), "{args:?}");
        }
        // Where a directory called `a=b` exists, only `a=b` has two meanings.
        let beside = |args: &[&str]| {
            parse_args(&owned(args), environment(&[]), |path| {
                path == Path::new("a=b") || path == Path::new("./a=b")
            })
        };
        let ambiguous = "a=b is a path that exists, and also gives a root the name a: \
                         write ./a=b for the path";
        assert_eq!(beside(&["serve", "a=b"]), Err(ambiguous.to_owned()));
        assert_eq!(
            beside(&["serve", "maps=./maps", "a=b"]),
            Err(ambiguous.to_owned())
        );
        for (args, config) in [
            (["serve", "./a=b"], defaults("./a=b")),
            (["serve", "a=c"], named(&[("a", "c")])),
        ] {
            assert_eq!(beside(&args), Ok(Command::Serve(config)), "{args:?}");
        }
    }

    #[test]
    fn an_endpoint_needs_one_s3_root_among_the_named() {
        let endpoint = ["--endpoint", "http://127.0.0.1:9000"];
        let given = |roots: &[&'static str]| parse(&[&["serve"], roots, &endpoint].concat());
        assert_eq!(
            given(&["maps=./maps", "photos=s3://bucket/p"]),
            Ok(Command::Serve(Config {
                endpoint: Some("http://127.0.0.1:9000".to_owned()),
                ..named(&[("maps", "./maps"), ("photos", "s3://bucket/p")])
            }))
        );
        assert_eq!(
            given(&["photos=gs://bucket/p", "maps=./maps"]),
            Err("--endpoint is for an S3 root, not maps=./maps photos=gs://bucket/p".to_owned())
        );
        assert_eq!(
            given(&["maps=s3://bucket/m", "photos=file:///images"]),
            Err("not an object store this server reads: file:///images".to_owned())
        );
    }

    #[test]
    fn arguments_no_command_reads_are_answered_with_the_usage() {
        for args in [
            &[][..],
            &["images"],
            &["--version", "extra"],
            &["--help", "extra"],
            &["healthcheck", "127.0.0.1:1", "extra"],
            &["check"],
            &["check", "--help"],
            &["check", "a", "--x"],
            &["check", "s3://a", "--endpoint"],
            &["check", "--endpoint", "http://127.0.0.1:1"],
            &["check", "s3://a", "--workers", "1"],
            &["check", "s3://a", "--endpoint", "http://127.0.0.1:1", "b"],
            &[
                "check",
                "s3://a",
                "--endpoint",
                "http://127.0.0.1:1",
                "b",
                "c",
            ],
        ] {
            assert_eq!(
                ran(args),
                (
                    ControlFlow::Break(ExitCode::FAILURE),
                    String::new(),
                    format!("{}\n", usage())
                ),
                "{args:?}"
            );
        }
    }

    #[test]
    fn each_flag_sets_its_own_field() {
        let rows = [
            (
                ["--bind", "0.0.0.0:80"],
                Config {
                    bind: SocketAddr::from(([0, 0, 0, 0], 80)),
                    ..defaults("images")
                },
            ),
            (
                ["--max-width", "100"],
                Config {
                    max_width: NonZero::new(100).expect("not zero"),
                    ..defaults("images")
                },
            ),
            (
                ["--max-height", "200"],
                Config {
                    max_height: NonZero::new(200).expect("not zero"),
                    ..defaults("images")
                },
            ),
            (
                ["--max-area", "5000000000"],
                Config {
                    max_area: NonZero::new(5_000_000_000).expect("not zero"),
                    ..defaults("images")
                },
            ),
            (
                ["--jpeg-quality", "60"],
                Config {
                    jpeg_quality: JpegQuality::new(60).expect("the encoder has it"),
                    ..defaults("images")
                },
            ),
            (
                ["--workers", "1"],
                Config {
                    pool: pool(1, 64),
                    ..defaults("images")
                },
            ),
            (
                ["--queue-depth", "0"],
                Config {
                    pool: pool(default_workers(), 0),
                    ..defaults("images")
                },
            ),
            (
                ["--public-base", "https://iiif.example.org"],
                Config {
                    public_base: Some(PublicBase("https://iiif.example.org".to_owned())),
                    ..defaults("images")
                },
            ),
            (
                ["--cache-max-age", "0"],
                Config {
                    cache_max_age: Duration::ZERO,
                    ..defaults("images")
                },
            ),
            (
                ["--drain-timeout", "0"],
                Config {
                    drain_timeout: Duration::ZERO,
                    ..defaults("images")
                },
            ),
            (
                ["--max-decode-pixels", "5000000000"],
                Config {
                    max_decode_pixels: NonZero::new(5_000_000_000).expect("not zero"),
                    ..defaults("images")
                },
            ),
            (
                ["--log-format", "json"],
                Config {
                    log_format: LogFormat::Json,
                    ..defaults("images")
                },
            ),
            (
                ["--idle-timeout", "1"],
                Config {
                    idle_timeout: Duration::from_secs(1),
                    ..defaults("images")
                },
            ),
        ];
        for ([flag, value], expected) in rows {
            assert_eq!(
                parse(&["serve", "images", flag, value]),
                Ok(Command::Serve(expected)),
                "{flag}"
            );
        }
    }

    #[test]
    fn an_object_root_takes_an_endpoint() {
        assert_eq!(
            parse(&[
                "serve",
                "s3://bucket/prefix",
                "--endpoint",
                "http://127.0.0.1:9000"
            ]),
            Ok(Command::Serve(Config {
                endpoint: Some("http://127.0.0.1:9000".to_owned()),
                ..defaults("s3://bucket/prefix")
            }))
        );
    }

    #[test]
    fn endpoint_is_refused_beside_a_root_that_is_not_s3() {
        const URL: &str = "http://127.0.0.1:9000";
        for root in ["images", "gs://bucket/prefix", "az://container/prefix"] {
            assert_eq!(
                parse(&["serve", root, "--endpoint", URL]),
                Err(format!("--endpoint is for an S3 root, not {root}"))
            );
            assert_eq!(
                parse_with(&["serve", root], &[("IIIF_SERVER_ENDPOINT", URL)]),
                Err(format!(
                    "IIIF_SERVER_ENDPOINT is for an S3 root, not {root}"
                ))
            );
        }
        assert_eq!(
            parse(&["serve", "file:///images", "--endpoint", URL]),
            Err("not an object store this server reads: file:///images".to_owned())
        );
    }

    #[test]
    fn an_object_root_takes_a_source_cache() {
        for root in [
            "s3://bucket/prefix",
            "gs://bucket/prefix",
            "az://container/prefix",
        ] {
            assert_eq!(
                parse(&["serve", root, "--source-cache", "0"]),
                Ok(Command::Serve(Config {
                    source_cache: 0,
                    ..defaults(root)
                })),
                "{root}"
            );
        }
    }

    #[test]
    fn an_object_root_takes_a_store_timeout() {
        for root in [
            "s3://bucket/prefix",
            "gs://bucket/prefix",
            "az://container/prefix",
        ] {
            assert_eq!(
                parse_with(
                    &["serve", root, "--store-timeout", "1"],
                    &[("IIIF_SERVER_STORE_TIMEOUT", "6")]
                ),
                Ok(Command::Serve(Config {
                    store_timeout: Duration::from_secs(1),
                    ..defaults(root)
                })),
                "{root}"
            );
        }
    }

    #[test]
    fn a_store_timeout_is_refused_beside_no_object_store() {
        assert_eq!(
            parse(&["serve", "images", "--store-timeout", "1"]),
            Err("--store-timeout is for an object-store root, not images".to_owned())
        );
        assert_eq!(
            parse_with(
                &["serve", "a=images", "b=masters"],
                &[("IIIF_SERVER_STORE_TIMEOUT", "1")]
            ),
            Err(
                "IIIF_SERVER_STORE_TIMEOUT is for an object-store root, not a=images b=masters"
                    .to_owned()
            )
        );
    }

    #[test]
    fn a_source_cache_is_refused_beside_no_object_store() {
        assert_eq!(
            parse(&["serve", "images", "--source-cache", "0"]),
            Err("--source-cache is for an object-store root, not images".to_owned())
        );
        assert_eq!(
            parse_with(
                &["serve", "a=images", "b=masters"],
                &[("IIIF_SERVER_SOURCE_CACHE", "0")]
            ),
            Err(
                "IIIF_SERVER_SOURCE_CACHE is for an object-store root, not a=images b=masters"
                    .to_owned()
            )
        );
    }

    #[test]
    fn flags_combine_and_the_last_of_a_repeated_one_holds() {
        assert_eq!(
            parse(&[
                "serve",
                "images",
                "--workers",
                "2",
                "--max-width",
                "100",
                "--workers",
                "3",
            ]),
            Ok(Command::Serve(Config {
                max_width: NonZero::new(100).expect("not zero"),
                pool: pool(3, 64),
                ..defaults("images")
            }))
        );
    }

    #[test]
    fn a_variable_sets_what_its_flag_sets() {
        for (variable, flag, value) in [
            ("IIIF_SERVER_BIND", "--bind", "0.0.0.0:80"),
            ("IIIF_SERVER_MAX_WIDTH", "--max-width", "100"),
            ("IIIF_SERVER_MAX_HEIGHT", "--max-height", "200"),
            ("IIIF_SERVER_MAX_AREA", "--max-area", "5000000000"),
            ("IIIF_SERVER_JPEG_QUALITY", "--jpeg-quality", "60"),
            ("IIIF_SERVER_WORKERS", "--workers", "1"),
            ("IIIF_SERVER_QUEUE_DEPTH", "--queue-depth", "0"),
            (
                "IIIF_SERVER_PUBLIC_BASE",
                "--public-base",
                "https://iiif.example.org",
            ),
            (
                "IIIF_SERVER_ENDPOINT",
                "--endpoint",
                "http://127.0.0.1:9000",
            ),
            ("IIIF_SERVER_SOURCE_CACHE", "--source-cache", "65536"),
            ("IIIF_SERVER_CACHE_MAX_AGE", "--cache-max-age", "60"),
            ("IIIF_SERVER_DRAIN_TIMEOUT", "--drain-timeout", "30"),
            (
                "IIIF_SERVER_MAX_DECODE_PIXELS",
                "--max-decode-pixels",
                "100",
            ),
            ("IIIF_SERVER_LOG_FORMAT", "--log-format", "json"),
            ("IIIF_SERVER_IDLE_TIMEOUT", "--idle-timeout", "120"),
            ("IIIF_SERVER_STORE_TIMEOUT", "--store-timeout", "5"),
        ] {
            let root = ["serve", "s3://bucket/prefix"];
            let set = parse_with(&root, &[(variable, value)]);
            assert!(set.is_ok(), "{variable}: {set:?}");
            assert_eq!(
                set,
                parse(&[&root[..], &[flag, value]].concat()),
                "{variable}"
            );
            assert_ne!(set, parse(&root), "{variable}");
        }
    }

    #[test]
    fn a_flag_holds_over_its_variable() {
        assert_eq!(
            parse_with(
                &[
                    "serve",
                    "images",
                    "--max-width",
                    "100",
                    "--jpeg-quality",
                    "60",
                    "--workers",
                    "2",
                    "--cache-max-age",
                    "60",
                    "--drain-timeout",
                    "30",
                    "--max-decode-pixels",
                    "100",
                    "--log-format",
                    "text",
                    "--idle-timeout",
                    "120",
                ],
                &[
                    ("IIIF_SERVER_CACHE_MAX_AGE", "61"),
                    ("IIIF_SERVER_DRAIN_TIMEOUT", "31"),
                    ("IIIF_SERVER_MAX_DECODE_PIXELS", "101"),
                    ("IIIF_SERVER_MAX_WIDTH", "300"),
                    ("IIIF_SERVER_MAX_HEIGHT", "200"),
                    ("IIIF_SERVER_JPEG_QUALITY", "90"),
                    // Judged as the first of a repeated flag is.
                    ("IIIF_SERVER_WORKERS", "0"),
                    ("IIIF_SERVER_LOG_FORMAT", "json"),
                    ("IIIF_SERVER_IDLE_TIMEOUT", "121"),
                ],
            ),
            Ok(Command::Serve(Config {
                max_width: NonZero::new(100).expect("not zero"),
                max_height: NonZero::new(200).expect("not zero"),
                jpeg_quality: JpegQuality::new(60).expect("the encoder has it"),
                pool: pool(2, 64),
                cache_max_age: Duration::from_secs(60),
                drain_timeout: Duration::from_secs(30),
                max_decode_pixels: NonZero::new(100).expect("not zero"),
                idle_timeout: Duration::from_secs(120),
                ..defaults("images")
            }))
        );
    }

    #[test]
    fn a_bad_variable_is_named_in_the_message() {
        for (variable, value, refusal) in [
            (
                "IIIF_SERVER_MAX_WIDTH",
                "x",
                "IIIF_SERVER_MAX_WIDTH: invalid digit found in string",
            ),
            (
                "IIIF_SERVER_BIND",
                "",
                "IIIF_SERVER_BIND: invalid socket address syntax",
            ),
            (
                "IIIF_SERVER_WORKERS",
                "0",
                "IIIF_SERVER_WORKERS must be at least 1",
            ),
            (
                "IIIF_SERVER_QUEUE_DEPTH",
                "2305843009213693952",
                "--workers and IIIF_SERVER_QUEUE_DEPTH together must be at most \
                 2305843009213693951",
            ),
            (
                "IIIF_SERVER_PUBLIC_BASE",
                "https://example.org/\u{e9}",
                "IIIF_SERVER_PUBLIC_BASE: invalid uri character",
            ),
            (
                "IIIF_SERVER_PUBLIC_BASE",
                "example.org",
                "IIIF_SERVER_PUBLIC_BASE needs http:// or https://",
            ),
            (
                "IIIF_SERVER_PUBLIC_BASE",
                "http://:80",
                "IIIF_SERVER_PUBLIC_BASE needs a host",
            ),
            (
                "IIIF_SERVER_PUBLIC_BASE",
                "https://example.org/a?b=c",
                "IIIF_SERVER_PUBLIC_BASE takes no query",
            ),
        ] {
            assert_eq!(
                parse_with(&["serve", "images"], &[(variable, value)]),
                Err(refusal.to_owned())
            );
        }
        let text = not_unicode();
        let garbled = |name: &str| {
            Err(if name == "IIIF_SERVER_ENDPOINT" {
                VarError::NotUnicode(text.clone())
            } else {
                VarError::NotPresent
            })
        };
        assert_eq!(
            parse_args(&owned(&["serve", "images"]), garbled, |_| false),
            Err(format!(
                "IIIF_SERVER_ENDPOINT: environment variable was not valid unicode: {text:?}"
            ))
        );
    }

    /// Kubernetes sets this one for a service named `iiif-server`.
    #[test]
    fn a_variable_that_is_no_setting_is_passed_over() {
        assert_eq!(
            parse_with(
                &["serve", "images"],
                &[("IIIF_SERVER_PORT", "tcp://10.0.0.1:6363")]
            ),
            Ok(Command::Serve(defaults("images")))
        );
    }

    #[test]
    fn a_value_that_does_not_parse_is_refused_by_its_flag() {
        let number = "invalid digit found in string";
        let quality = "not a whole number from 1 to 100";
        for (flag, value, reason) in [
            ("--bind", "x", "invalid socket address syntax"),
            ("--max-width", "x", number),
            ("--max-height", "x", number),
            ("--max-area", "x", number),
            ("--jpeg-quality", "x", quality),
            ("--jpeg-quality", "0", quality),
            ("--jpeg-quality", "101", quality),
            ("--workers", "x", number),
            ("--queue-depth", "x", number),
            ("--cache-max-age", "x", number),
            ("--drain-timeout", "x", number),
            ("--max-decode-pixels", "x", number),
            ("--log-format", "x", "neither text nor json"),
            ("--idle-timeout", "x", number),
            ("--store-timeout", "x", number),
        ] {
            assert_eq!(
                parse(&["serve", "images", flag, value]),
                Err(format!("{flag}: {reason}"))
            );
        }
    }

    #[test]
    fn a_flag_without_its_value_is_refused() {
        assert_eq!(
            parse(&["serve", "images", "--bind"]),
            Err("--bind needs a value".to_owned())
        );
    }

    /// The flags that a line of the usage has, each with the form of its value.
    fn flags_in(line: &str) -> Vec<&str> {
        line.split(" [")
            .skip(1)
            .filter_map(|part| part.strip_suffix(']')?.split_once(' '))
            .map(|(flag, _)| flag)
            .collect()
    }

    #[test]
    fn the_help_states_what_the_record_reads() {
        let help = ran(&["--help"]).1;
        for (verb, command) in [
            (Verb::Serve, "iiif-server serve "),
            (Verb::Check, "iiif-server check "),
            (Verb::Healthcheck, "iiif-server healthcheck "),
        ] {
            let line = help
                .lines()
                .find(|line| line.contains(command))
                .expect("a line of the usage");
            let read: Vec<&str> = verb.flags().iter().map(|flag| flag.name()).collect();
            assert_eq!(flags_in(line), read, "{command}");
        }
        // The other words that start as a flag does: the commands, and a file.
        let known: Vec<&str> = Flag::VARIANTS
            .iter()
            .map(|flag| flag.name())
            .chain(["--version", "--help", "--name", "--"])
            .collect();
        for word in help.split(|character: char| character != '-' && !character.is_alphanumeric()) {
            assert!(!word.starts_with("--") || known.contains(&word), "{word}");
        }
        let numbers = help.split_whitespace().collect::<Vec<_>>().join(" ");
        for (flag, before, after) in [
            (Flag::Bind, "/healthz (default ", ")"),
            (
                Flag::SourceCache,
                "for the next request: ",
                " bytes of them",
            ),
            (Flag::StoreTimeout, "has not answered within ", " seconds"),
            (Flag::CacheMaxAge, "may keep an answer for ", " seconds"),
            (Flag::DrainTimeout, "waits up to ", " seconds"),
            (Flag::MaxDecodePixels, "one of more than ", " pixels"),
            (Flag::LogFormat, "gives text or json. The default is ", "."),
            (Flag::IdleTimeout, "no whole request for ", " seconds"),
            (Flag::JpegQuality, "encoded at quality ", ","),
        ] {
            let stated = format!("{before}{}{after}", flag.default_value());
            assert!(numbers.contains(&stated), "{stated}");
        }
    }

    #[test]
    fn the_usage_has_each_flag_with_the_form_of_its_value() {
        assert_eq!(
            synopsis(Verb::Serve),
            "[--bind ADDR] [--max-width N] [--max-height N] [--max-area N] \
             [--jpeg-quality N] [--workers N] [--queue-depth N] [--public-base URL] \
             [--endpoint URL] [--source-cache BYTES] [--cache-max-age SECONDS] \
             [--drain-timeout SECONDS] [--max-decode-pixels N] [--log-format text|json] \
             [--idle-timeout SECONDS] [--store-timeout SECONDS]"
        );
        assert_eq!(
            synopsis(Verb::Check),
            "[--endpoint URL] [--max-decode-pixels N] [--store-timeout SECONDS]"
        );
    }

    #[test]
    fn the_variables_fill_the_lines_of_the_help() {
        assert_eq!(
            variables(),
            "IIIF_SERVER_BIND, IIIF_SERVER_MAX_WIDTH, IIIF_SERVER_MAX_HEIGHT,\n\
             IIIF_SERVER_MAX_AREA, IIIF_SERVER_JPEG_QUALITY, IIIF_SERVER_WORKERS,\n\
             IIIF_SERVER_QUEUE_DEPTH, IIIF_SERVER_PUBLIC_BASE, IIIF_SERVER_ENDPOINT,\n\
             IIIF_SERVER_SOURCE_CACHE, IIIF_SERVER_CACHE_MAX_AGE,\n\
             IIIF_SERVER_DRAIN_TIMEOUT, IIIF_SERVER_MAX_DECODE_PIXELS,\n\
             IIIF_SERVER_LOG_FORMAT, IIIF_SERVER_IDLE_TIMEOUT, IIIF_SERVER_STORE_TIMEOUT"
        );
    }

    #[test]
    fn unknown_flag_is_refused() {
        assert_eq!(
            parse(&["serve", "images", "--colour", "red"]),
            Err(format!("unknown flag --colour\n{}", usage()))
        );
    }

    #[test]
    fn a_pool_of_no_workers_is_refused() {
        assert_eq!(
            parse(&["serve", "images", "--workers", "0"]),
            Err("--workers must be at least 1".to_owned())
        );
    }

    #[test]
    fn a_pool_past_the_semaphore_ceiling_is_refused() {
        let past = "--workers and --queue-depth together must be at most 2305843009213693951";
        for flags in [
            vec!["--queue-depth", "18446744073709551615"],
            vec!["--queue-depth", "2305843009213693952"],
            // Either count fits alone.
            vec!["--workers", "2", "--queue-depth", "2305843009213693950"],
            vec!["--queue-depth", "2305843009213693950", "--workers", "2"],
        ] {
            assert_eq!(
                parse(&[&["serve", "images"], flags.as_slice()].concat()),
                Err(past.to_owned()),
                "{flags:?}"
            );
        }
        assert_eq!(
            parse(&[
                "serve",
                "images",
                "--workers",
                "1",
                "--queue-depth",
                "2305843009213693950",
            ]),
            Ok(Command::Serve(Config {
                pool: pool(1, Semaphore::MAX_PERMITS - 1),
                ..defaults("images")
            })),
            "the ceiling itself"
        );
    }

    #[test]
    fn a_limit_of_zero_is_refused() {
        for flag in [
            "--max-width",
            "--max-height",
            "--max-area",
            "--max-decode-pixels",
            "--idle-timeout",
            "--store-timeout",
        ] {
            assert_eq!(
                parse(&["serve", "images", flag, "0"]),
                Err(format!("{flag}: number would be zero for non-zero type"))
            );
        }
    }

    #[test]
    fn a_limit_longer_than_the_clock_holds_is_refused() {
        let with = |value| parse(&["serve", "images", "--idle-timeout", value]);
        assert_eq!(
            with("4294967295"),
            Ok(Command::Serve(Config {
                idle_timeout: Duration::from_secs(0xFFFF_FFFF),
                ..defaults("images")
            }))
        );
        assert_eq!(
            with("4294967296"),
            Err("--idle-timeout: number too large to fit in target type".to_owned())
        );
    }

    #[test]
    fn a_public_base_is_an_address() {
        for (text, address) in [
            ("https://example.org", "https://example.org"),
            ("https://example.org/", "https://example.org"),
            ("https://example.org/images/", "https://example.org/images"),
            ("http://127.0.0.1:8080//", "http://127.0.0.1:8080"),
        ] {
            assert_eq!(
                PublicBase::new("--public-base", text),
                Ok(PublicBase(address.to_owned())),
                "{text}"
            );
        }
        for (text, refusal) in [
            ("example.org", "--public-base needs http:// or https://"),
            ("/images", "--public-base needs http:// or https://"),
            (
                "ftp://example.org",
                "--public-base needs http:// or https://",
            ),
            ("http://:80", "--public-base needs a host"),
            ("https://example.org/a?b=c", "--public-base takes no query"),
            (
                "https://example.org/a\u{1}b",
                "--public-base: invalid uri character",
            ),
            (
                "https://example.org/\u{e9}",
                "--public-base: invalid uri character",
            ),
        ] {
            assert_eq!(
                parse(&["serve", "images", "--public-base", text]),
                Err(refusal.to_owned()),
                "{text}"
            );
        }
    }

    #[test]
    fn the_version_line_names_a_known_revision() {
        assert_eq!(
            version_line("unknown"),
            format!("iiif-server {}", crate::VERSION)
        );
        assert_eq!(
            version_line("0123abc"),
            format!("iiif-server {} (0123abc)", crate::VERSION)
        );
    }

    #[test]
    fn version_and_help_are_written_to_the_output() {
        assert_eq!(
            ran(&["--version"]),
            (
                ControlFlow::Break(ExitCode::SUCCESS),
                format!("{}\n", version_line(REVISION)),
                String::new()
            )
        );
        assert_eq!(
            ran(&["--help"]),
            (
                ControlFlow::Break(ExitCode::SUCCESS),
                format!("{}\n", usage()),
                String::new()
            )
        );
    }

    #[test]
    fn a_refused_command_line_is_written_to_the_error_stream() {
        assert_eq!(
            ran(&["serve", "images", "--unknown", "1"]),
            (
                ControlFlow::Break(ExitCode::FAILURE),
                String::new(),
                format!("unknown flag --unknown\n{}\n", usage())
            )
        );
    }

    #[test]
    fn a_server_to_run_is_handed_on_with_nothing_written() {
        assert_eq!(
            ran(&["serve", "images"]),
            (
                ControlFlow::Continue(defaults("images")),
                String::new(),
                String::new()
            )
        );
    }

    #[test]
    fn an_output_that_cannot_be_written_fails_the_command() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path().to_str().expect("a UTF-8 path");
        for args in [&["--version"][..], &["--help"], &["check", path]] {
            let mut full: &mut [u8] = &mut [];
            let mut err = Vec::new();
            assert_eq!(
                run(
                    &owned(args),
                    environment(&[]),
                    |_| false,
                    &mut full,
                    &mut err
                ),
                ControlFlow::Break(ExitCode::FAILURE),
                "{args:?}"
            );
            assert_eq!(err, b"", "{args:?}");
        }
    }

    #[test]
    fn healthcheck_succeeds_on_200_and_writes_nothing() {
        let addr = canned_response("HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nok\n")
            .expect("bind ephemeral port");
        assert_eq!(
            probed(addr),
            (
                ControlFlow::Break(ExitCode::SUCCESS),
                String::new(),
                String::new()
            )
        );
    }

    /// Nothing listening is the ordinary "still starting up" case, and it must
    /// fail rather than hang. The system's number for the refusal differs from
    /// one platform to the next.
    #[test]
    fn a_failed_probe_says_why_on_the_error_stream() {
        let refusal = net::TcpStream::connect(CLOSED).expect_err("nothing listens");
        assert_eq!(
            probed(CLOSED),
            (
                ControlFlow::Break(ExitCode::FAILURE),
                String::new(),
                format!("healthcheck: connect {CLOSED}: {refusal}\n")
            )
        );
    }

    /// A server that accepts and never answers is as unhealthy as none.
    #[test]
    fn healthcheck_fails_when_no_answer_comes() {
        let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind ephemeral port");
        let addr = silent.local_addr().expect("local addr");
        let mut err = Vec::new();
        let code = run_healthcheck(addr, Duration::from_millis(50), &mut err)
            .expect("the line is written");
        assert_eq!(code, ExitCode::FAILURE);
        assert_eq!(
            String::from_utf8(err).expect("the line is UTF-8"),
            format!("healthcheck: no answer from {addr} within 50ms\n")
        );
    }

    /// A saturated server answers 503 on the image routes but /healthz stays
    /// 200; anything else means unhealthy, and the container must be restarted
    /// rather than left serving errors.
    #[tokio::test]
    async fn the_probe_names_a_status_that_is_not_200() {
        let addr = canned_response("HTTP/1.1 503 Service Unavailable\r\n\r\n")
            .expect("bind ephemeral port");
        assert_eq!(
            probe_health(addr).await,
            Err("/healthz answered 503".to_owned())
        );
    }

    /// The status line is judged alone: a code on a later line is not one.
    #[tokio::test]
    async fn the_probe_refuses_an_answer_without_a_status_line() {
        for response in ["", "garbage\r\n200 200\r\n"] {
            let addr = canned_response(response).expect("bind ephemeral port");
            assert_eq!(
                probe_health(addr).await,
                Err("no status line in response".to_owned()),
                "{response:?}"
            );
        }
    }

    #[test]
    fn check_accepts_a_directory_with_a_readable_master() {
        let root = TempDir::new().expect("a scratch directory");
        fs::copy(repository(MASTER), root.path().join("master.tif"))
            .expect("the fixture is copied");
        assert_eq!(
            checked(&[root.path()]).0,
            ControlFlow::Break(ExitCode::SUCCESS)
        );
    }

    #[test]
    fn check_accepts_an_empty_directory() {
        let root = TempDir::new().expect("a scratch directory");
        assert_eq!(
            checked(&[root.path()]).0,
            ControlFlow::Break(ExitCode::SUCCESS)
        );
    }

    #[test]
    fn check_fails_on_a_path_that_does_not_exist() {
        let root = TempDir::new().expect("a scratch directory");
        assert_eq!(
            checked(&[&root.path().join("absent")]).0,
            ControlFlow::Break(ExitCode::FAILURE)
        );
    }

    /// Two masters, one of them in a subdirectory, and two files that are
    /// not masters.
    #[test]
    fn every_file_below_the_path_is_checked() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path();
        let nested = path.join("nested");
        fs::create_dir_all(&nested).expect("a subdirectory");
        for master in [path.join("a.tif"), nested.join("b.tif")] {
            fs::copy(repository(MASTER), master).expect("the fixture is copied");
        }
        for other in [nested.join("notes.txt"), path.join("notes.txt")] {
            fs::write(other, "not an image").expect("a text file");
        }
        let refusal = open(&path.join("notes.txt"))
            .err()
            .expect("a text file is no master");
        assert_eq!(
            printed(&[path]),
            [
                accepted(&path.join("a.tif")),
                accepted(&nested.join("b.tif")),
                rejected(&nested.join("notes.txt"), &refusal),
                rejected(&path.join("notes.txt"), &refusal),
                "checked 4 file(s), 2 rejected".to_owned(),
            ]
        );
    }

    #[test]
    fn check_reads_every_path_it_is_given() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path();
        // Not in name order, which is not the order given.
        let (sound, refused) = (path.join("sound.tif"), path.join("refused.txt"));
        fs::copy(repository(MASTER), &sound).expect("the fixture is copied");
        fs::write(&refused, "not an image").expect("a text file");
        let why = open(&refused).err().expect("a text file is no master");
        assert_eq!(
            checked(&[&sound, &refused]),
            (
                ControlFlow::Break(ExitCode::FAILURE),
                format!(
                    "{}\n{}\nchecked 2 file(s), 1 rejected\n",
                    accepted(&sound),
                    rejected(&refused, why)
                ),
                String::new()
            )
        );
    }

    /// The lines of a copy of `two_pages.tif` at `path`.
    fn two_pages(path: &Path) -> [String; 2] {
        [
            (1, "384×256, 128px tiles, scale factors [1, 2, 4]"),
            (2, "256×320, 128px tiles, scale factors [1, 2, 4]"),
        ]
        .map(|(page, found)| format!("{}/{page}: OK — {found}", path.display()))
    }

    #[test]
    fn each_page_of_a_file_has_a_line_of_its_own() {
        let path = repository("tests/fixtures/two_pages.tif");
        let [first, second] = two_pages(&path);
        assert_eq!(
            printed(&[&path]),
            [first, second, "checked 1 file(s), 0 rejected".to_owned()]
        );
    }

    #[test]
    fn a_file_with_a_page_that_is_refused_is_rejected() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path().join("scan.tif");
        let mut bytes =
            fs::read(repository("tests/fixtures/two_pages.tif")).expect("the fixture is read");
        // Tag 259, one number of 16 bits: how an image is compressed. The
        // second page's own is the fourth, and is made one that is unknown.
        let entry = [3, 1, 3, 0, 1, 0, 0, 0];
        let (at, _) = bytes
            .windows(entry.len())
            .enumerate()
            .filter(|(_, window)| *window == entry)
            .nth(3)
            .expect("the page says how it is compressed");
        let compression = bytes.iter_mut().skip(at).nth(entry.len());
        *compression.expect("a number follows") = 0xFF;
        fs::write(&path, bytes).expect("the copy is written");
        let (end, out, err) = checked(&[&path]);
        assert_eq!(end, ControlFlow::Break(ExitCode::FAILURE));
        assert_eq!(err, "");
        let [first, _] = two_pages(&path);
        let start = format!("{first}\n{}/2: REJECTED — ", path.display());
        let why = out.strip_prefix(&start).expect("the second is rejected");
        assert_eq!(why.lines().count(), 2, "{out}");
        assert!(why.ends_with("\nchecked 1 file(s), 1 rejected\n"), "{out}");
    }

    #[test]
    fn a_first_image_that_is_not_read_has_a_line_and_so_has_the_page_after() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path().join("scan.tif");
        let [_, second] = two_pages(&path);
        for (edits, what) in UNREAD_FIRST.into_iter().zip([
            "a TIFF whose image is not in strips alone or in tiles alone",
            "unknown photometric interpretation",
            "inconsistent bits per sample: [8, 8, 16]",
        ]) {
            let file = with_an_unread_first(edits).expect("the fixture is changed");
            fs::write(&path, file).expect("the file is written");
            let (end, out, err) = checked(&[&path]);
            assert_eq!(end, ControlFlow::Break(ExitCode::FAILURE), "{what}");
            assert_eq!(err, "", "{what}");
            let start = format!(
                "{}/1: REJECTED — unsupported master: {what} — ",
                path.display()
            );
            let rest = out.strip_prefix(&start).expect("the first is rejected");
            let (_, after) = rest.split_once('\n').expect("the line ends");
            assert_eq!(
                after,
                format!("{second}\nchecked 1 file(s), 1 rejected\n"),
                "{what}"
            );
        }
    }

    #[test]
    fn a_master_given_twice_is_checked_once() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path();
        let master = path.join("master.tif");
        fs::copy(repository(MASTER), &master).expect("the fixture is copied");
        for paths in [[master.as_path(), &master], [path, &master]] {
            assert_eq!(
                printed(&paths),
                [
                    accepted(&master),
                    "checked 1 file(s), 0 rejected".to_owned(),
                ],
                "{paths:?}"
            );
        }
    }

    #[test]
    fn check_reads_a_file_named_as_a_flag_is_by_its_path() {
        let root = TempDir::new().expect("a scratch directory");
        let master = root.path().join("./--name");
        fs::copy(repository(MASTER), &master).expect("the fixture is copied");
        assert_eq!(
            printed(&[&master]),
            [
                accepted(&master),
                "checked 1 file(s), 0 rejected".to_owned(),
            ]
        );
    }

    /// They are too small to be advised on; one that is not is in
    /// [`advice_follows_the_verdict_of_its_master`].
    #[test]
    fn check_accepts_a_sound_plain_master() {
        for (name, width, height) in [
            ("rgb_plain.jpg", 1024_u32, 768_u32),
            ("rgb_progressive.jpg", 512_u32, 384_u32),
            ("rgb_arithmetic.jpg", 512_u32, 384_u32),
            ("rgb_arithmetic_progressive.jpg", 512_u32, 384_u32),
            ("rgb_plain.png", 512_u32, 384_u32),
            ("rgb_plain.gif", 512_u32, 384_u32),
            ("rgb_plain.webp", 512_u32, 384_u32),
            ("rgb_plain.bmp", 512_u32, 384_u32),
            ("rgb_plain.ppm", 512_u32, 384_u32),
            ("rgb_plain.jxl", 512_u32, 384_u32),
            ("layout_strips.tif", 512_u32, 384_u32),
        ] {
            let path = repository("tests/fixtures").join(name);
            assert_eq!(
                printed(&[&path]),
                [
                    format!("{}: OK — {width}×{height}, untiled", path.display()),
                    "checked 1 file(s), 0 rejected".to_owned(),
                ]
            );
        }
    }

    /// Each opens, for its header is whole.
    #[test]
    fn check_rejects_a_plain_master_whose_pixels_are_cut() {
        for (name, why) in [
            (
                "cut_rgb.png",
                "corrupt master: PNG decode: unexpected end of file",
            ),
            (
                "cut_lossless_gray.jpg",
                if cfg!(windows) {
                    "corrupt master: the JPEG's image data ends before the file says it does, so \
                    the file may be cut short, or lack only its end, which can be written \
                    without loss \u{2014} copy it again from its source; only if you have looked \
                    at the picture and it is whole, then write a copy of it with the two bytes \
                    FF D9 after its last"
                } else {
                    "corrupt master: the JPEG's image data ends before the file says it does, so \
                    the file may be cut short, or lack only its end, which can be written \
                    without loss \u{2014} copy it again from its source; only if you have looked \
                    at the picture and it is whole, then convert with: { cat in.jpg; printf \
                    '\\377\\331'; } > out.jpg"
                },
            ),
        ] {
            let path = repository("tests/fixtures").join(name);
            assert_eq!(
                printed(&[&path]),
                [
                    rejected(&path, why),
                    "checked 1 file(s), 1 rejected".to_owned(),
                ]
            );
        }
    }

    /// Each has a wrong checksum, which another decoder may read past: of its
    /// header, and of its image data.
    #[test]
    fn a_broken_file_is_not_called_ok() {
        for (name, found, chunk) in [
            ("xhdn0g08.png", "0x56112528", "IHDR"),
            ("xcsn0g01.png", "0xd02f14c9", "IDAT"),
        ] {
            let why = format!(
                "corrupt master: PNG decode: CRC error: expected 0x4353554d have {found} while \
                decoding ChunkType {{ type: {chunk}, critical: true, private: false, reserved: \
                false, safecopy: false }} chunk."
            );
            let path = repository("vendor/pngsuite").join(name);
            let (ended, out, err) = checked(&[&path]);
            assert_eq!(ended, ControlFlow::Break(ExitCode::FAILURE));
            assert_eq!(err, "");
            assert_eq!(
                out.lines().collect::<Vec<_>>(),
                [&*rejected(&path, why), "checked 1 file(s), 1 rejected",]
            );
        }
    }

    /// The first half of each opens but that of a WebP, which states its length,
    /// and that of a JPEG XL, whose decoder finds that it is cut.
    #[test]
    fn check_rejects_half_a_master_that_is_decoded_whole() {
        let root = TempDir::new().expect("a scratch directory");
        for (name, why) in [
            ("rgb_plain.gif", "GIF decode: "),
            (
                "rgb_plain.webp",
                "the WebP ends before the length it states",
            ),
            ("rgb_plain.bmp", "BMP decode: "),
            ("rgb_plain.ppm", "PNM decode: "),
            (
                "rgb_plain.jxl",
                "JPEG XL: the file ends before its picture does",
            ),
        ] {
            let whole = fs::read(repository("tests/fixtures").join(name)).expect("it is read");
            let (half, _) = whole.split_at(whole.len() / 2);
            let path = root.path().join(name);
            fs::write(&path, half).expect("the file is written");
            let said = printed(&[&path]);
            let start = format!("{}: REJECTED — corrupt master: {why}", path.display());
            assert!(
                matches!(&*said, [first, tally] if first.starts_with(&start)
                    && tally == "checked 1 file(s), 1 rejected"),
                "{said:?}"
            );
        }
    }

    /// A BMP of 33×21 pixels, all of the first of two colours, in so many `bits`
    /// each. Its rows end in padding.
    fn padded_bmp(bits: u16) -> Vec<u8> {
        let row = u32::from(bits)
            .saturating_mul(33)
            .div_ceil(32)
            .saturating_mul(4);
        let pixels = row.saturating_mul(21);
        [
            b"BM".as_slice(),
            &pixels.saturating_add(62).to_le_bytes(),
            // The pixels start after the two headers and the palette.
            b"\0\0\0\0\x3E\0\0\0",
            b"\x28\0\0\0\x21\0\0\0\x15\0\0\0\x01\0",
            &bits.to_le_bytes(),
            // No compression, and two colours.
            &[0; 16],
            b"\x02\0\0\0\0\0\0\0",
            b"\0\0\0\0\xFF\xFF\xFF\0",
            &vec![0; usize::try_from(pixels).expect("they are few")],
        ]
        .concat()
    }

    #[test]
    fn check_rejects_a_bmp_whose_padding_is_read_as_pixels() {
        let root = TempDir::new().expect("a scratch directory");
        for (bits, row) in [(1, "5"), (4, "17")] {
            let path = root.path().join(format!("{bits}.bmp"));
            fs::write(&path, padded_bmp(bits)).expect("the file is written");
            let said = printed(&[&path]);
            let start = format!(
                "{}: REJECTED — unsupported master: a BMP of {bits} bits to a pixel in rows of \
                {row} bytes",
                path.display()
            );
            assert!(
                matches!(&*said, [first, tally] if first.starts_with(&start)
                    && tally == "checked 1 file(s), 1 rejected"),
                "{said:?}"
            );
        }
    }

    /// A pyramid is not decoded: a tile that is not sound is found by the
    /// request that needs it.
    #[test]
    fn check_reads_no_tile_of_a_pyramid() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path().join("damaged.tif");
        let mut damaged = fs::read(repository(MASTER)).expect("the fixture is read");
        // The first tile's data, right after the header of the file.
        damaged
            .get_mut(8..)
            .and_then(|rest| rest.first_chunk_mut())
            .map(|bytes| *bytes = [0; 1000])
            .expect("the fixture is longer");
        fs::write(&path, damaged).expect("the file is written");
        assert_eq!(
            printed(&[&path]),
            [accepted(&path), "checked 1 file(s), 0 rejected".to_owned()]
        );
        let mut master = open(&path).expect("the master opens");
        let (width, height) = master.dimensions();
        let tile = ImageRequest::parse("0,0,256,256/max/0/default.png").expect("a valid request");
        let config = defaults("masters");
        let limits = Limits::new(config.max_width, config.max_height, config.max_area);
        let plan =
            evaluate(&tile, width, height, master.layout(), limits).expect("within the limits");
        assert!(
            execute(master.as_mut(), &plan, JpegQuality::DEFAULT).is_err(),
            "the tile is damaged"
        );
    }

    /// Over four million pixels and no pyramid: the master is advised on.
    #[test]
    fn advice_follows_the_verdict_of_its_master() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path().join("large.png");
        let mut small =
            open(&repository("tests/fixtures/rgb_plain.png")).expect("the fixture is a master");
        let (width, height) = small.dimensions();
        let request =
            ImageRequest::parse("full/^2001,2000/0/default.png").expect("a valid request");
        let plan = evaluate(
            &request,
            width,
            height,
            small.layout(),
            Limits::new(
                NonZero::new(2001).expect("not zero"),
                NonZero::new(2000).expect("not zero"),
                NonZero::new(4_002_000).expect("not zero"),
            ),
        )
        .expect("the size is within the limits");
        let large =
            execute(small.as_mut(), &plan, JpegQuality::DEFAULT).expect("the fixture is enlarged");
        fs::write(&path, large).expect("the file is written");
        let master = open(&path).expect("the PNG is a master");
        let [advisory] = <[Advice; 1]>::try_from(master.advisories()).expect("one advisory");
        assert_eq!(
            printed(&[&path]),
            [
                format!("{}: OK — 2001×2000, untiled", path.display()),
                "  colour: sRGB".to_owned(),
                format!("  advice: {advisory}"),
                "checked 1 file(s), 0 rejected".to_owned(),
            ]
        );
    }

    /// The JPEG of 1024×768 with this EXIF `block` for its own, which is its
    /// first segment.
    fn jpeg_with_exif(block: &[u8]) -> Vec<u8> {
        let stored = fs::read(repository("tests/fixtures/rgb_plain.jpg")).expect("the fixture");
        let (start, own) = stored.split_at(2);
        let (&[_, marker, high, low], _) = own.split_first_chunk().expect("a segment");
        assert_eq!(marker, 0xE1);
        // A segment's length counts itself, and not its marker.
        let whole = usize::from(u16::from_be_bytes([high, low])).saturating_add(2);
        let (_, rest) = own.split_at(whole);
        let length = u16::try_from(block.len().saturating_add(8)).expect("it is short");
        let segment = [b"\xFF\xE1", &length.to_be_bytes()[..], b"Exif\0\0", block].concat();
        [start, &segment, rest].concat()
    }

    /// An EXIF block of one entry: an orientation of 6.
    const TURNED: &[u8] = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";

    #[test]
    fn check_prints_a_turned_master_as_it_is_served() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path().join("turned.jpg");
        fs::write(&path, jpeg_with_exif(TURNED)).expect("the file is written");
        assert_eq!(
            printed(&[&path]),
            [
                format!("{}: OK — 768×1024, untiled", path.display()),
                "  orientation: 6, stored turned".to_owned(),
                "checked 1 file(s), 0 rejected".to_owned(),
            ]
        );
    }

    #[test]
    fn check_advises_on_an_orientation_that_cannot_be_read() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path().join("unread.jpg");
        let (cut, _) = TURNED.split_at(20);
        fs::write(&path, jpeg_with_exif(cut)).expect("the file is written");
        let master = open(&path).expect("the JPEG is a master");
        let [advisory] = <[Advice; 1]>::try_from(master.advisories()).expect("one advisory");
        assert!(advisory.what.starts_with("its orientation cannot be read"));
        assert_eq!(
            printed(&[&path]),
            [
                format!("{}: OK — 1024×768, untiled", path.display()),
                format!("  advice: {advisory}"),
                "checked 1 file(s), 0 rejected".to_owned(),
            ]
        );
    }

    /// What a file says its colours are is named, by the profile's own name.
    #[test]
    fn check_names_the_colours_it_follows() {
        for (name, colour) in [("tiff_p3.tif", "sP3C"), ("tiff_cmyk.tif", "Chemical proof")] {
            let path = repository("tests/fixtures").join(name);
            assert_eq!(
                printed(&[&path]),
                [
                    format!(
                        "{}: OK — 512×384, 256px tiles, scale factors [1, 2]",
                        path.display()
                    ),
                    format!("  colour: {colour}"),
                    "checked 1 file(s), 0 rejected".to_owned(),
                ]
            );
        }
    }

    /// The fixture `tiff_p3.tif`, said to be stored a quarter turned, after a
    /// page of 16×32 gray pixels in one strip that says nothing of itself.
    fn plain_then_declared() -> Vec<u8> {
        let mut file =
            fs::read(repository("tests/fixtures/tiff_p3.tif")).expect("the fixture is read");
        // One number of 16 bits, which is 1. The first is the page's own image's.
        let upright = [0x12, 1, 3, 0, 1, 0, 0, 0, 1, 0];
        let (at, _) = file
            .windows(upright.len())
            .enumerate()
            .find(|(_, window)| *window == upright)
            .expect("the fixture says how it is stored");
        let value = file.iter_mut().skip(at).nth(8);
        *value.expect("a number follows") = 6;

        file.resize(file.len().next_multiple_of(2), 0);
        let place = u32::try_from(file.len()).expect("the file is small");
        // Its pixels are whatever bytes follow the header.
        let entries = [
            (256, 16),
            (257, 32),
            (258, 8),
            (262, 1),
            (273, 8),
            (279, 512),
        ];
        file.extend([6, 0]);
        for (name, number) in entries {
            file.extend(u16::to_le_bytes(name));
            // One number of 32 bits.
            file.extend([4, 0, 1, 0, 0, 0]);
            file.extend(u32::to_le_bytes(number));
        }
        // What was the first directory comes after this one, which is now first.
        let first: Vec<_> = file.splice(4..8, place.to_le_bytes()).collect();
        file.extend(first);
        file
    }

    #[test]
    fn what_check_prints_of_a_page_stands_under_that_page() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path().join("scan.tif");
        fs::write(&path, plain_then_declared()).expect("the file is written");
        assert_eq!(
            printed(&[&path]),
            [
                format!("{}/1: OK — 16×32, untiled", path.display()),
                format!(
                    "{}/2: OK — 384×512, 256px tiles, scale factors [1, 2]",
                    path.display()
                ),
                "  orientation: 6, stored turned".to_owned(),
                "  colour: sP3C".to_owned(),
                "checked 1 file(s), 0 rejected".to_owned(),
            ]
        );
    }

    /// A TIFF of `width` by 2,000 pixels of 8-bit black in one strip, and a last
    /// tag, one number of 16 bits.
    fn in_one_strip(width: u16, (tag, value): (u16, u16)) -> Vec<u8> {
        let pixels = u32::from(width).saturating_mul(2000);
        // Width, height, bits, colour (0 as black), the strip's place and
        // length, then the last. The strip follows the directory.
        let mut entries = vec![
            (256, width.into()),
            (257, 2000),
            (258, 8),
            (262, 1),
            (273, 122),
            (279, pixels),
        ];
        entries.push((tag, value.into()));
        entries.sort_unstable();
        entries.push((339, 1));
        let mut file = b"II*\0\x08\0\0\0\x08\0".to_vec();
        for (name, number) in entries {
            file.extend(u16::to_le_bytes(name));
            // One number of 32 bits.
            file.extend([4, 0, 1, 0, 0, 0]);
            file.extend(u32::to_le_bytes(number));
        }
        file.extend([0; 16]);
        file.resize(pixels.saturating_add(122).try_into().expect("a file"), 0);
        file
    }

    #[test]
    fn a_large_untiled_tiff_is_accepted_with_advice() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path().join("large.tif");
        // An orientation of 1: it is stored as it is viewed.
        fs::write(&path, in_one_strip(2001, (274, 1))).expect("the file is written");
        assert_eq!(
            printed(&[&path]),
            [
                format!("{}: OK — 2001×2000, untiled", path.display()),
                "  advice: large untiled TIFF: each request decodes every strip it touches, and \
                 each strip is as wide as the image \u{2014} convert with: vips tiffsave \
                 \"in.tif[fail_on=warning]\" out.tif --tile --pyramid --compression deflate"
                    .to_owned(),
                "checked 1 file(s), 0 rejected".to_owned(),
            ]
        );
    }

    /// Nor is a strip decoded: one that is not sound is found by the request that
    /// needs it, as a tile is.
    #[test]
    fn check_reads_no_strip_of_an_untiled_tiff() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path().join("cut.tif");
        let mut cut = in_one_strip(16, (274, 1));
        cut.truncate(1000);
        fs::write(&path, cut).expect("the file is written");
        assert_eq!(
            printed(&[&path]),
            [
                format!("{}: OK — 16×2000, untiled", path.display()),
                "checked 1 file(s), 0 rejected".to_owned(),
            ]
        );
    }

    #[test]
    fn a_tiff_the_decoder_reads_wrong_is_rejected() {
        for (tag, what) in [
            (266, "states a FillOrder of 2, which is not read"),
            (
                317,
                "states a Predictor of 2 and is compressed with None, which has none",
            ),
        ] {
            let root = TempDir::new().expect("a scratch directory");
            let path = root.path().join("wrong.tif");
            fs::write(&path, in_one_strip(16, (tag, 2))).expect("the file is written");
            let why = format!(
                "unsupported master: IFD 0 {what} \u{2014} convert with: vips tiffsave \
                 \"in.tif[fail_on=warning]\" out.tif --tile --pyramid --compression deflate"
            );
            assert_eq!(
                printed(&[&path]),
                [
                    rejected(&path, why),
                    "checked 1 file(s), 1 rejected".to_owned(),
                ]
            );
        }
    }

    /// With two links the paths double at every step, so a walk that took
    /// each one would not end.
    #[test]
    fn a_directory_that_links_to_itself_is_walked_once() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path();
        fs::copy(repository(MASTER), path.join("master.tif")).expect("the fixture is copied");
        for name in ["a", "b"] {
            link(".", &path.join(name)).expect("the link is made");
        }
        assert_eq!(
            printed(&[path]),
            [
                accepted(&path.join("master.tif")),
                "checked 1 file(s), 0 rejected".to_owned(),
            ]
        );
    }

    #[test]
    fn a_master_reached_by_two_names_is_checked_once() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path();
        fs::copy(repository(MASTER), path.join("master.tif")).expect("the fixture is copied");
        link("master.tif", &path.join("link.tif")).expect("the link is made");
        assert_eq!(
            printed(&[path]),
            [
                accepted(&path.join("link.tif")),
                "checked 1 file(s), 0 rejected".to_owned(),
            ]
        );
    }

    #[test]
    fn a_link_to_nothing_is_rejected() {
        let root = TempDir::new().expect("a scratch directory");
        let dangling = root.path().join("link.tif");
        link("absent.tif", &dangling).expect("the link is made");
        let unopened = dangling.canonicalize().expect_err("it leads nowhere");
        assert_eq!(
            printed(&[root.path()]),
            [
                rejected(&dangling, &unopened),
                "checked 1 file(s), 1 rejected".to_owned(),
            ]
        );
    }

    /// The system's words for the loop differ from one platform to the next.
    #[test]
    fn a_loop_of_links_is_rejected() {
        let root = TempDir::new().expect("a scratch directory");
        let (here, there) = (root.path().join("here"), root.path().join("there"));
        link("there", &here).expect("the link is made");
        link("here", &there).expect("the link is made");
        let refusal = here.canonicalize().expect_err("a loop names no file");
        assert_eq!(
            printed(&[root.path()]),
            [
                rejected(&here, &refusal),
                rejected(&there, &refusal),
                "checked 2 file(s), 2 rejected".to_owned(),
            ]
        );
    }

    #[test]
    fn the_lines_are_in_name_order() {
        let root = TempDir::new().expect("a scratch directory");
        let path = root.path();
        let below = path.join("b");
        fs::create_dir_all(&below).expect("a subdirectory");
        for master in [path.join("c"), path.join("a"), below.join("d")] {
            fs::copy(repository(MASTER), master).expect("the fixture is copied");
        }
        assert_eq!(
            printed(&[path]),
            [
                accepted(&path.join("a")),
                accepted(&below.join("d")),
                accepted(&path.join("c")),
                "checked 3 file(s), 0 rejected".to_owned(),
            ]
        );
    }

    #[test]
    fn a_listing_that_fails_part_way_is_a_failure() {
        let failure = io::Error::other("the disk stopped answering");
        let cause = in_name_order([Ok("c".into()), Err(failure), Ok("a".into())].into_iter())
            .expect_err("the listing is not whole");
        assert_eq!(cause.kind(), io::ErrorKind::Other);
        assert_eq!(cause.to_string(), "the disk stopped answering");

        let paths = in_name_order([Ok("c".into()), Ok("a".into())].into_iter())
            .expect("the listing is whole");
        assert_eq!(paths, [PathBuf::from("a"), PathBuf::from("c")]);
    }

    /// What only a Unix file system has: a pipe, a mode that lets nobody
    /// read, and a name of any bytes.
    #[cfg(unix)]
    mod unix {
        use std::{
            ffi::OsString,
            os::unix::{ffi::OsStringExt as _, fs::PermissionsExt as _},
            process::Command,
        };

        use iiif_harness::output;

        use super::*;

        /// Text of the system's that is no Unicode.
        pub(super) fn not_unicode() -> OsString {
            OsString::from_vec(vec![0xff])
        }

        /// Nothing writes to the pipe, so an open that waited for a writer would
        /// never end.
        #[test]
        fn check_rejects_a_pipe_and_ends() {
            let root = TempDir::new().expect("a scratch directory");
            let path = root.path();
            fs::copy(repository(MASTER), path.join("master.tif")).expect("the fixture is copied");
            let made = output(Command::new("mkfifo").arg(path.join("pipe"))).expect("mkfifo runs");
            assert!(made.status.success(), "{made:?}");
            assert_eq!(
                printed(&[path]),
                [
                    accepted(&path.join("master.tif")),
                    rejected(&path.join("pipe"), "source not found"),
                    "checked 2 file(s), 1 rejected".to_owned(),
                ]
            );
        }

        /// Permissions are what makes a directory unreadable, so this holds for
        /// any user but root.
        #[test]
        fn an_unreadable_directory_is_a_failure() {
            let root = TempDir::new().expect("a scratch directory");
            let path = root.path();
            fs::set_permissions(path, fs::Permissions::from_mode(0o000)).expect("a mode of none");
            let told = checked(&[path]);
            let mut out = Vec::new();
            let mut full: &mut [u8] = &mut [];
            let args = owned(&["check", path.to_str().expect("a UTF-8 path")]);
            let untold = run(&args, environment(&[]), |_| false, &mut out, &mut full);
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))
                .expect("the mode restored");
            assert_eq!(
                told,
                (
                    ControlFlow::Break(ExitCode::FAILURE),
                    "checked 0 file(s), 1 rejected\n".to_owned(),
                    format!(
                        "{}: unreadable directory: Permission denied (os error 13)\n",
                        path.display()
                    )
                )
            );
            // An error stream that refuses the line ends the walk.
            assert_eq!(untold, ControlFlow::Break(ExitCode::FAILURE));
            assert_eq!(out, b"");
        }
    }

    /// What Windows has in its own way.
    #[cfg(windows)]
    mod windows {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt as _};

        /// Text of the system's that is no Unicode: half a surrogate pair.
        pub(super) fn not_unicode() -> OsString {
            OsString::from_wide(&[0xd800])
        }
    }
}
