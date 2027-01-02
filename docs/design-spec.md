# Design Spec — Modern IIIF Image Server

**Status:** DECIDED — scoping session 2026-07-26, amended the same day by a full
inline dependency evaluation (crate sources downloaded and inspected, official
spec/compliance documents and validator status re-verified). Milestones M0 to M7
are built, except what this document marks "not built". **Naming:** the repo
name `iiif-server` is a deliberate placeholder. Product name and domain are
deferred to the launch milestone (M8). The constraint this first imposed was to
publish nothing to any registry until named, because registry names are forever.
The amendment below narrows it.

> **AMENDED 2026-08-01 — registry publication is unblocked for the container
> image and release binaries; the announcement is not.** Owner decision,
> applying the amendment recorded on issue #38 (2026-07-30). The blanket rule
> conflated two very different registries. A **GHCR path** is renameable at the
> cost of a republish and one line in each consumer's compose file; what is
> genuinely permanent is the repository that *builds and signs* the artifact,
> because with keyless signing the identity a verification policy names is the
> workflow path — and that is settled. A **crates.io name** is the opposite:
> unreclaimable, and publishing the library crates would additionally create a
> public Rust API with semver obligations, so that half of the rule stands
> permanently rather than pending a name (see `docs/release-engineering.md`).
> The spec's other distinction survives intact: **public ≠ announced.**
> Publishing an image is not announcing a product, and no candidate product name
> appears anywhere. OSS-Fuzz enrolment stays at M8, where the real name is the
> actual prerequisite.

The GitHub repo itself is **public from M0** (decided 2026-07-26, CI economics:
public repos get unlimited free Actions minutes including the free arm64 runners
our x86/ARM matrix wants; a later rename/transfer redirects cleanly, unlike
registries). **Public ≠ announced:** no candidate product names in docs, issues,
branches, or commits before M8; no announcement before M8.

**Audience:** a fresh session (or contributor) who needs the design and its
reasons. The [README](../README.md#building-and-developing) has the setup and
the build.

---

## Mission

A complete, correct, boring implementation of the IIIF Image API — **3.0 level 2
and 2.1 level 2, each with the entire optional feature table** — as a single
static binary with a maintenance floor that is low, honest, and precisely
characterized. The engine serves the Image API, and no other API. **Zero C code
parses untrusted input, anywhere in the product.**

The structural bet, stated precisely: **the spec surface is frozen** — Image API
3.0 unchanged since 2020, 2.1 since 2016, image codecs are frozen file formats.
The dependency surface is *not* frozen and we do not pretend it is; instead it
is split into two classes (below) so that forced change is confined to a small,
named set. Therefore a *complete* implementation is a reachable state, not an
aspiration, and one that stays complete once reached.

Contrast exhibit: Cantaloupe's 6.0 milestone — 36 issues of pure platform debt
(Spring Boot replatform, dead-dependency escapes like JAI, codec-interaction
bugs, four actual conformance fixes), delivering roughly nothing new to an end
user. The spec never moved; its foundations did. This project inverts those
choices so no such milestone can ever be needed.

## Conformance target — the complete build

**1.0 ships the entire IIIF Image API 3.0 compliance table: level 2 plus every
optional feature**, with exactly one asterisk (webp, below). Verified against
the spec and compliance documents as pulled 2026-07-26.

| Surface | 1.0 ships | Notes |
| --- | --- | --- |
| Region | `full`, `square`, `x,y,w,h`, `pct:x,y,w,h` | Complete |
| Size | `max`, `w,`, `,h`, `pct:n`, `w,h`, `!w,h` and **all `^` upscaling forms** | Upscaling supported ⇒ spec requires `maxWidth`/`maxArea` published — we always publish limits anyway (DoS posture) |
| Rotation | Arbitrary floating-point degrees + mirroring (`!n`) | 90° steps and mirroring came with the core milestones, arbitrary rotation with the completionist sweep (M6): pure computation, zero new deps |
| Quality | `default`, `color`, `gray`, `bitonal` | Complete |
| Output formats | `jpg`, `png` (core, the L2 requirement), then `tif`, `jp2`, `gif`, `pdf`, `webp` in M6 | tif: `tiff` crate already present · jp2: `j2k` encode path, lossless in 1024 px tiles · gif: a small pure-Rust crate, its palette from `color_quant` · pdf: hand-rolled single-image wrapper · **webp: lossless-only via `image-webp`** — the single asterisk: valid `image/webp`, larger files, documented in one README sentence. No lossy webp because the lossy encoder of `image-webp` 0.2.5, the version in the lock, writes wrong pictures ([#626]) |
| Source formats | TIFF, tiled or not, with a pyramid or not, JP2, JPH (HTJ2K), a bare codestream of either coding, plain JPEG, PNG, GIF, WebP, BMP, PNM, JPEG XL | What real collections hold; working JP2 is the differentiator vs incumbents — and HTJ2K arrives free with `j2k`, a capability no OpenJPEG-based incumbent has. Full matrix in "Source-format matrix" below |
| HTTP (required at L2) | CORS + OPTIONS preflight · JSON-LD content negotiation for info.json (with `Vary`) · base-URI → info.json redirect | Conformance items, not polish — they belong to M1 |
| HTTP (optional) | HEAD · canonical `Link rel="canonical"` · profile `Link` header · float-formatting canonicalization rules | All cheap, all shipped |
| info.json | All required props · `tiles` and `sizes` **derived from the actual pyramid structure**, less what the limits refuse · `maxWidth`/`maxHeight`/`maxArea` always published | Accurate tiles/sizes make viewers request only natively-cheap tiles — an underrated performance feature incumbents fumble |
| v2.1 endpoint | Full translation layer over the same engine — **all 18 named v2.1 features**, enumerated from the official compliance document: `regionByPx`, `regionByPct`, `regionSquare`, `sizeByW`, `sizeByH`, `sizeByPct`, `sizeByWh`, `sizeByConfinedWh`, `sizeByDistortedWh`, `sizeAboveFull`, `rotationBy90s`, `rotationArbitrary`, `mirroring`, `baseUriRedirect`, `canonicalLinkHeader`, `profileLinkHeader`, `cors`, `jsonldMediaType` | `full`↔`max` aliasing, profile-array info.json shape, `@id` vs `id`, `sizeAboveFull` mapped to the engine upscale path, `sizeByDistortedWh` (v2-only, dropped in v3) is non-aspect-preserving `w,h` — trivial for the resampler. Mounted at `/iiif/2/`, v3 at `/iiif/3/`. Both validator-locked |

**Why full-table is optimal, not maximalist:** every optional feature is either
pure math (rotation, `square`, `^` forms, bitonal, canonicalization) or
encode-only output (gif, pdf, webp-lossless, tif, jp2). None adds a tracked
dependency: tif, jp2, gif and webp are encoded by the crates that decode
them, and the rest is in the pin-forever class. The forced-maintenance surface
of the full-table build is **identical** to a bare-L2 build; the decoders set
the floor and we need those anyway. Same cost, far stronger claim.

**Error semantics (spec-defined, engine-enforced):** 400 malformed,
out-of-range, a quality or format the API does not name, or, whatever the path,
a request that breaks HTTP's rule on `Host` (RFC 9112, section 3.2) · 403 a
master whose whole decode would pass the resource ceiling · 404 unknown
identifier · 500 a master that cannot be read or decoded · 503 overload
(backpressure, with `Retry-After`). 501 is never sent: no request the grammar
accepts names an unimplemented feature. 401, and any 403 about who may ask,
belong to the proxy layer, not the engine.

**A path is split, then decoded.** Every segment of an Image API request after
its prefix is percent-decoded once, after the path is split on `/` and before
anything reads it: the identifier, and the parameters or `info.json` that follow
it. So a `^` that a browser sends as `%5E` is a `^`; an encoded `/` separates
nothing; and `%255E` is the text `%5E`, which no parameter holds. The canonical
link and the `ETag` are made from the request as read, the same however it was
spelled, and the link is written with a literal `^`. The server's own names are
matched as they are sent: `/healthz`, `/metrics`, and the prefix's `iiif`, `3`
and `2`. No client encodes them, and a proxy that refuses `/metrics` by its path
is not passed by another spelling.

**Capability is baked in, not toggled.** The binary supports exactly one honest
feature set; info.json is generated from that fact, identical for every image.
No feature knobs, no way for a deployment to misdeclare itself or fall out of
conformance. In info.json only the numeric limits and the base of the `id` vary
by deployment.

## Stack

- **Rust stable**, at the version `mise.rust.toml` pins. No crate is published,
  so none declares a minimum.
- **HTTP: `hyper` 1.x directly + `tokio`. No web framework.** Rationale: our
  routing *is* the IIIF grammar parser we build anyway (two endpoint families);
  CORS/HEAD/conditional-request handling are a few honest lines each; hyper and
  tokio carry real multi-year 1.x stability promises. (Note the corrected claim:
  hyper, tokio and `tokio-io-timeout` are the *only* 1.x crates in the tracked
  class — avoiding axum removed one churn source, not the last one. The
  two-class doctrine below is what actually bounds churn.)
- **Pure-Rust image pipeline — no libvips, no glib tree, no system libraries:**
  - Decode: `tiff` (delegates JPEG-in-TIFF to zune-jpeg and WebP to `image-webp`),
    `zune-jpeg`, `png`, `j2k`, `gif`, `zune-bmp`, `zune-ppm`, `jxl-oxide`
  - Encode: `jpeg-encoder`, `png`, `tiff`, `gif`, `color_quant` (a GIF's
    palette), `j2k`, hand-rolled single-image PDF, `image-webp` (lossless)
  - Resample: `fast_image_resize` (SIMD)
  - Colour: **`moxcms`** converts each master to sRGB by what its file says its
    colours are. It is at the version `j2k` pins, so the tree has one engine.
    Actively maintained, `forbid(unsafe_code)` when built without SIMD feature
    flags, as it is here. `qcms` rejected: dormant on crates.io since early
    2024, 103 raw unsafe sites. `kamadak-exif` reads the EXIF block, in which a
    camera names Adobe RGB and says which way up it was held.
- **JP2/HTJ2K: `j2k` — pure Rust, DECIDED as primary (source-verified
  2026-07-26).** The engine crate `j2k-native` is `#![forbid(unsafe_code)]`
  *including* its SIMD (via `fearless_simd`); MIT OR Apache-2.0. Its API is the
  IIIF access pattern verbatim: tile decode, ROI decode, reduced-resolution
  decode, and region-at-scale in one call, which is the one the server makes
  (`decode_region_scaled_pow2_into`). Decodes HTJ2K (Part 15) as well as classic
  JP2.
  - **Risk register (eyes open):** young (0.x, single org `frames-sg`, low
    download count) · input model is `&[u8]`, so a JP2 master is read whole,
    from a local root as from an object store, whose blocks the bounded source
    cache keeps (see Architecture) · internal rayon parallelism is set for each
    decode through its `CpuDecodeParallelism` setting (see the worker pool in
    Architecture) · decomposition-level metadata for info.json `tiles`/`sizes`
    is exposed by its API, so no marker parse of our own is needed.
  - **Fallback ladder:** all codecs sit behind a trait in `core`. Plan B is
    vendored-FFI OpenJPEG (battle-tested, upstream CVE tracking, costs the zero-C
    headline) — a contained swap, verifiable against
    the differential goldens. The `openjp2` c2rust transpile is **dropped**:
    unsafe-riddled like the C it was translated from, but with CVE fixes lagging
    upstream — the worst of both paths.
- **Sources: `object_store`** (Apache Arrow project) — DECIDED, coverage over
  purity. It reads the root's address, and opens three kinds of store: S3 and
  what speaks its protocol, custom endpoint URLs included, Google Cloud Storage
  and Azure Blob Storage. The tests run it against an S3 server inside the test
  process and against an emulator of each of the other two. The local
  filesystem is read with the standard library. We consume a builder for each
  store and three calls, `head`, a ranged `get_opts` and, for `check`,
  `list_with_delimiter`, so its 0.x breaking majors are mechanical renames
  absorbed at bump time; in exchange it owns the credential swamp (access keys,
  IMDS, IRSA). A hand-rolled S3 client was evaluated and rejected.
- **TLS roots:** the image carries the certificate bundle as a file, and
  `SSL_CERT_FILE` points `rustls` at it: a `FROM scratch` image has no system
  root store. Bundle refreshes are routine Renovate items. The plan of
  2026-07-26 was `rustls` with bundled `webpki-roots`:
  > **CORRECTED 2026-08-01.** This is not what shipped, and the drift went
  > unnoticed until an SBOM was generated from the binary. `reqwest` 0.13
  > removed the bundled-roots option outright: every rustls path now resolves to
  > `rustls-platform-verifier`, i.e. the operating system trust store, which a
  > `FROM scratch` image does not have. The goal survives without dependency
  > surgery — the image carries the certificate bundle as a file with
  > `SSL_CERT_FILE` pointing at it, and is still `FROM scratch`. Worth noting
  > the failure shape this hid: serving local files works regardless, so only
  > `s3://` deployments would have broken.
- **Allocator:** mimalloc version 3 with its basic mitigations: guard pages,
  randomisation, encoded free lists and detection of a double free. musl's
  malloc is a known multithreaded-workload hazard, and on 2026-07-26 the M0
  bench measured the `mimalloc` crate of that day 1.5–2.0× faster than it on
  concurrent decode ([record](spikes/alloc-bench.md)). So mimalloc ships — it is
  C, classified honestly as **trusted-compute C that never parses hostile
  bytes**. The precise headline: *zero C parsing untrusted input.*
- **TLS crypto provider: `ring`** — DECIDED 2026-12-24 (owner). Its C and
  assembly are **trusted compute, in the same class as the allocator**, and the
  headline stands as worded.
  - **Reason:** that code does arithmetic (ciphers, hashes, elliptic curves, big
    numbers) on buffers whose bounds Rust has already fixed. It never decides
    where a field begins or ends. In the published image, every format that
    arrives from the network is read by Rust: the TLS record and the handshake
    by `rustls`, the certificate by `rustls-webpki`.
  - **Limit:** when the root is an object store, the bytes that arithmetic runs
    over do come from the network, so a fault inside a cipher or curve routine
    is reachable from there. The claim is *zero C parses untrusted input*. It
    must not be shortened to say that no C touches untrusted bytes.
- **Observability:** `tracing` logs · `/healthz` · minimal hand-rolled
  Prometheus text `/metrics` (request counts by family, responses by status
  class, latency histogram, decodes in flight and queued, 503 count, build
  identity; zero new deps).
- **Workspace:** three product crates: `core` (pure library: grammar, pipeline,
  info.json, codec trait — the grammar layer does no I/O), `server` (library and
  binary), `sources` (local and object-store backends). Three members
  are never shipped: `iiif-harness` and the fuzz harness, which are test tooling,
  and `workspace-hack`, which is generated and holds no code: it gives every
  member's tests the same features of each dependency.
  **`unsafe_code = "forbid"` workspace-wide** — the JP2 boundary crate from the
  original plan is deleted; it existed to contain unsafe, and there is none left
  to contain. **Licensed AGPL-3.0-only** (decided 2026-07-26); contributions are
  signed off under the DCO. Every dependency is permissively licensed, verified
  by `cargo-deny` against the organisation's list.

### Dependency doctrine — the two classes

A dependency forces work only if it **(a)** parses hostile or semi-trusted bytes
(security advisories, forever) or **(b)** churns underneath us (0.x breaking
majors, absorbed at bump time). Sorting the tree by that metric:

| Class | Members | Policy |
| --- | --- | --- |
| **Tracked** (security watch, forever) | `hyper`, `tokio`, `tokio-io-timeout`, `rustls`, `object_store`, `tiff`, `zune-jpeg`, `png`, `j2k`, `moxcms`, `kamadak-exif`, `gif`, `image-webp`, `zune-bmp`, `zune-ppm`, `jxl-oxide` | Renovate + advisory response within the MAINTENANCE.md window. Sixteen crates, all Rust — memory safety demotes decoder advisories from RCE-class to mostly DoS-class. `ring`, the crypto provider under `rustls`, is C and assembly, ruled on above |
| **Pin-forever** (no hostile bytes, pure compute) | `fast_image_resize`, `jpeg-encoder`, `color_quant`, PDF writer, all geometry/rotation/canonicalization math, `lru` (which block of a master, and which colour conversion, to evict) | Pinned at known-good versions; never forced to update, and moved by a release that corrects what the crate computes. `fast_image_resize` being at major v6 is irrelevant — nobody sends an attack payload through a resampler |

Honesty note, on the record: apart from `hyper`, `tokio` and `tokio-io-timeout`,
the tracked class is 0.x (versions as inspected 2026-07-26: tiff 0.11.3,
zune-jpeg 0.5.15, png 0.18.1, j2k 0.7.5, object_store 0.14.1; and as taken
2026-12-31: moxcms 0.8.1, kamadak-exif 0.6.1, image-webp 0.2.5). Those three
read a master's own bytes as the decoders do: its colour profile, its EXIF
block, and the WebP tiles of a TIFF. The committed lockfile makes churn opt-in;
the steady state is a handful of interventions a year, mostly auto-merged. That
— not "zero maintenance" — is the claim, and it survives audit.

## Architecture

- **Stateless; no derivative cache.** Every info.json and image carries a strong
  `ETag` and `Cache-Control: public, max-age=3600`, or the seconds that
  `--cache-max-age` gives, and `If-None-Match` is answered with a 304 that
  repeats them and, for info.json, `Vary`. Derivative caching is the
  CDN/reverse-proxy's job. (Cantaloupe's derivative-cache machinery is a pre-CDN
  artifact.)
  - **One precise carve-out, decided now so it can't be lawyered later:** a
    **bounded in-memory source cache** is allowed. It holds blocks of 65,536
    bytes of the masters in object stores, whatever is in them: TIFF headers,
    IFDs and tile indexes, tiles, or a JP2. One cache serves every object root,
    `--source-cache` is its budget, and the block unused for longest is evicted.
    This is not derivative caching: the CDN can never cache source reads.
    Bounded, in-memory, evicting — no disk, no invalidation protocol. A block
    is kept under the version of its object (ETag, time modified, size), so one
    of an older version is never found, and ages out.
- **The source-read seam is `Read + Seek`:** a master's bytes are read by its
  decoder, on demand and under a pool permit, from whatever holds it: the open
  file, or an object. Resolving an identifier reads none of them; for an object
  it is one `head`, or two for a page by its number.
  An object is read by range: a read takes the blocks it spans
  from the source cache, and fetches those the cache lacks, from the first to
  the last, in one request. Each answer names the version of the object it is
  from. One that is not the version resolved ends the request in a 500, so no
  request decodes bytes of two versions. (M0 defined an asynchronous byte-range
  trait here. Every decoder is synchronous, nothing was ever read through it,
  and it is deleted.)
- **No TLS in-process.** Terminate at the proxy/CDN; documented deployment
  recipe.
- **No auth in the engine.** Access control = reverse proxy (`auth_request` /
  forward-auth pattern), documented as a recipe. Seam exists; revisit post-1.0
  only if reality demands.
- **Bounded blocking-worker pool** for every request that opens a master, an
  image or an info.json, with explicit queue depth; overflow → 503 +
  `Retry-After`. Pool size and queue depth are the two tuning knobs of the DoS
  posture, alongside always-published `maxWidth`/`maxHeight`/`maxArea` and the
  decompression-bomb guards: a pixel ceiling on the kinds that decode whole
  (`--max-decode-pixels`), a limit on what the decoder of a JPEG XL holds, three
  bytes for each pixel of that ceiling, and the TIFF and JP2 decoders' own
  allocation limits.
  `j2k` may use its internal threads while a worker is free and runs serially
  when the pool is full. An info.json request takes a worker as an image does,
  since opening a master of any kind but TIFF reads the whole file, though
  it decodes no pixel. One whose tag `If-None-Match` holds is a 304
  that opens no master and takes none. A `*` does the same, but for a page by its
  number: the master alone says whether it has that page.
- **Threat model, explicit:** source masters are operator-curated (semi-trusted;
  a malicious master is an availability problem, not RCE, because every decoder
  is Rust, as set below) · request URLs are hostile (fuzzed grammar + identifier
  resolution, and whole requests at the front door) · resource exhaustion is the
  primary live threat (limits + backpressure above). This is why
  zero-C-parsing-untrusted-input is a security property, not an aesthetic.
- **The bar for a decoder:** no C parses a master. A decoder in Rust may hold
  `unsafe` code where its crate is maintained and its format has a seed in the
  nightly fuzz run, which runs every decoder under AddressSanitizer. Counted on
  2026-12-26: `zune-jpeg`, which reads every JPEG master, has about 224 uses of
  it. The crates of `jxl-oxide` have about 370 (`jxl-render` 114, `jxl-grid`
  107, `jxl-color` 93, `jxl-modular` 52), most of them arithmetic written for
  one kind of processor, and `brotli-decompressor` beneath them has 42.
- **Identifier resolution is a named security component:** exactly one
  percent-decode pass (spec rules: encoded slashes and `/ ? # [ ] @ %`), no
  re-decode, canonical-path traversal rejection. Directly fuzzed. On Windows a
  local root also answers 404 for a segment with a colon, which there names a
  stream: `a.tif::$DATA` is `a.tif` again. A device's name (`NUL`), a last dot
  or space and `< > " | ? *` need no rule: the root is in the extended form
  (`\\?\`), where they are letters of a name like others. Nor does a short name
  (`A-LONG~1.TIF`): it is a second name the disk gives a file inside the root,
  as `A.TIF` is for `a.tif` on a disk that folds case.
- **Near-zero config:** `<binary> serve ./images` or `<binary> serve
  s3://bucket/prefix --endpoint https://…` just works. Every setting is a flag,
  and has an environment variable named from it: `IIIF_SERVER_MAX_WIDTH` for
  `--max-width`. A flag holds over its variable. The environment also gives the
  object-store client its credentials and region, and the log its filter
  (`RUST_LOG`) and, at a terminal, no colour (`NO_COLOR`). Anti-pattern on
  record: Cantaloupe's ~200-key properties file.
- **The address in a document** needs no setting either. What `id`, the
  canonical link and the redirect of a base URI start with is `--public-base`
  where it is set, and nothing of the request is then read. Otherwise the scheme
  and the host each come from the first of these that gives one: `proto` and
  `host` of the first element of `Forwarded` (RFC 7239); the first value of
  `X-Forwarded-Proto` and of `X-Forwarded-Host`; `http` and the `Host` header,
  or the host of an absolute request target. A scheme that is not `http` or
  `https`, or a host that is none, is a 400 that names the header, and so is a
  request that names no host where the answer would hold an address. `Vary` on
  an info.json and on that redirect names all of these headers where the request
  is read. No path prefix is read from a request.
- **One root, or several named ones:** `<binary> serve ./images` serves one.
  `<binary> serve maps=./maps photos=s3://bucket/p` serves two, and the first
  segment of an identifier is the name of its root: `maps%2Fsheet1.tif` in a URI
  is `sheet1.tif` in `./maps`. An identifier that names no root is a 404. An
  argument is a named root where the text before its first `=` is a name: what
  the first segment of an identifier can be, by the identifier's own rule. So
  `./a=b` and `s3://bucket/x=y` are single roots. An argument with two meanings
  is refused: `a=b`, where a file or directory of that name exists. The roots are
  all named or there is one, and no two have one name. Every root is opened at
  start. Credentials are the environment's, one set for each kind of store: two
  buckets of one account are one server's, and two S3 providers with different
  keys are two servers.
- **A page has the name of its file, a slash and its number:** `scan.tif/2`,
  which is `scan.tif%2F2` in a URI, is the second page of `scan.tif`. The number
  counts from 1, in decimal, with no sign and no leading zero. Each page is a
  master: it has an info.json and an `ETag` of its own, and the file's own
  identifier is its first page. A real name always wins. The identifier as it is
  written is looked for first, and only where it names nothing, and its last
  segment is such a number, is what comes before it looked for. In a bucket both
  keys can exist, and then the object is served and not the page. The second
  look is one request to the store. A page past the last is a 404, and so is a
  page's number on a master of one page: one picture has one identifier.
- **ETag definition (M5):** hash of everything the bytes depend on. For every
  document: identifier, source version (store ETag or mtime, and size), binary
  version. For info.json also: API version, the media type chosen, the three
  limits, and the base URI its `id` is built from. For an image also: the
  canonical path, and the output width and height the plan resolved, which the
  path of `max` does not hold. For a JPEG or a PDF also: the JPEG quality.
  Cheap, correct, no state.
- **`<binary> check` subcommand:** master inspection, of a file, a directory,
  or the address of an object store that `serve` would take. A store is walked
  as a directory is, folder by folder in name order, and only listed and read.
  For a local path it opens no connection. It opens each master, prints its
  size, tiles and scale factors as they are served, its orientation where it is
  stored turned, and what its file says its colours are, and rejects one that
  does not open; one outside the source-format matrix is rejected with its
  remedy. Each page of a file of several has a line of its own, under the name
  it is asked for by, and the file is rejected where one of them is.
  A plain JPEG, a PNG, a GIF, a WebP, a BMP or a PNM, which any request
  decodes whole, is decoded once, so one that is cut short is rejected too. So is
  a JPEG XL, of which a request decodes its own region: one whose whole picture
  takes more than the limit on a decode is rejected, though smaller requests of
  it would be served. A pyramid's tiles are not decoded. It advises on a master
  of more than 4,000,000
  pixels that has no reduced level: one of a kind that decodes whole, a JPEG XL,
  a TIFF
  without a pyramid, and a JP2 with a single resolution level or served from its
  full size alone; and on an untiled TIFF of that size, whatever its levels. It
  also advises an HTJ2K copy of a lossless classic JP2 past that size. Of a
  master of any size it says where the colour profile cannot be read. It names
  the command for such a copy, there and for one resolution level, only for a
  kind of lossless file whose copy the tests show to hold the same pixels. One
  of another kind, or lossy, is told with one level to be encoded again from its
  source, and so is one whose half level the decoder reads wrong. One of a kind
  that decodes whole is told a
  command by its kind, as a rejected master is.
  Converts the incumbent's #1 support burden into setup-time advice. Operator
  tooling, not spec surface.

## Source-format matrix (M2 acceptance criteria)

"Complete" implementations die by unstated pixel-format edge cases, so the
matrix is stated and closed:

**Supported:** TIFF, in tiles or in strips, with a pyramid or without —
none/deflate/LZW/PackBits/ModernJPEG(tag 7) compression, shared `JPEGTables`
(the JPEG path delegates to the zune-jpeg we ship anyway — zero added deps),
8-bit and 16-bit gray, RGB and CMYK, chunky and planar, with alpha or without,
chunky 8-bit YCbCr incl. subsampled; a tile or a strip in JPEG may be sequential
or progressive, in Huffman or in arithmetic coding, or lossless in Huffman
coding, of one component, or of the three of RGB at full resolution in one scan;
1-bit gray, of either zero, in the same but JPEG, and in CCITT Group 4; and
chunky 8-bit RGB, with alpha or without, in WebP · BigTIFF: supported, as TIFF
is · JP2 and HTJ2K via `j2k`, one or three channels, incl. 16-bit, subsampled
components, a palette and a colour profile, in a JP2 file, in a JPH file or as a
bare codestream of either coding, which holds no palette · plain JPEG in Huffman
or in arithmetic coding, with loss or without, incl. CMYK/YCCK (zune-jpeg) · PNG
of every colour type and depth · GIF, its first frame on the logical screen ·
WebP, lossy and lossless, the first frame of an animation · BMP of 1, 2, 4, 8,
16, 24 and 32 bits to a pixel, in run lengths, or holding a whole JPEG or PNG ·
PNM, which is binary PGM and PPM (P5 and P6), of 8 or 16 bits · JPEG XL, lossy
and lossless, of gray, RGB or CMYK, as a bare codestream or in boxes, the first
frame of an animation.

A TIFF holds one page or several, and each is a master. An image that is not
marked reduced begins a page. A refused page keeps no other from being served,
and its commands copy that page alone.

A page is one picture and its reduced levels. A level is an image marked
reduced (`NewSubfileType`), smaller than the one above it, of the same shape,
and of the page's own kind: gray, RGB or CMYK. Each side is smaller than the
side above it, but that a side of one pixel stays one, and one side at least is
smaller. How a level is stored is its own: its tiles or strips, compression,
predictor, planes, depth and alpha, and Y′CbCr or RGB. A page with an
image that is marked reduced and is no level of it is rejected.

Every master is served in sRGB, a gray one on sRGB's curve. Where a file says
what its colours are, they are converted; where it does not, or what it says
cannot be read, its samples are taken for sRGB, and `check` says so of the
second. What a file says is, in a TIFF, the profile of a page's own image,
for every level; in a JPEG, its profile, or Adobe RGB where its EXIF
interoperability index is `R03`; in a PNG, the first it has of `cICP`, `iCCP`,
`sRGB`, and `gAMA` with `cHRM`; in a JP2, its colour specification box. The
conversion is relative colorimetric. A profile that moves no sample of gray, red,
green or blue by more than 1 of 255 is sRGB, and the samples are served as they
are stored. Of inks that no profile describes, each of cyan, magenta and yellow
leaves what is left of white times what black leaves of it.

The conversion is done as the samples are decoded, at their own depth, and is the
first thing done to them: before they are cut to 8 bits, laid over white or
resampled. Nothing after a decoder knows of it. A JPEG XL of 8 bits or fewer that
is coded by transform has no whole numbers of that depth, and its decoder gives
more: its samples are converted at 16 bits, and rounded to the nearest of 8
after.

Every master is served at 8 bits. A 16-bit TIFF, PNG, PNM or JPEG XL sample is
its high
byte, so one image is served the same from each; the JPEG 2000 decoder rounds to
the nearest. A 1-bit sample is 0 or 255, and the largest sample that a PNM says
it may hold is white. Alpha, which a TIFF, a PNG, a GIF, a WebP, a BMP and a
JPEG XL may have, is flattened over white, at 8 bits and rounded to the nearest,
and so is
what the frame of a GIF or of an animated WebP leaves bare. A TIFF may store its
colours multiplied by their alpha (`ExtraSamples` 1), and so may a JPEG XL:
where they are converted,
they are divided by it first. A JP2 with a palette is served from its full size
alone, because a reduced level averages the palette's indices, which are not
colours.

A strip is a tile as wide as the image, and a region is decoded from the strips
its rows touch. A TIFF page whose own image is in strips lists
no `tiles`.

A master is the picture its file says it is. Where the file states an
orientation from 2 to 8, it is stored mirrored, turned or both, and all that the
server says and serves is of the picture as viewed: the width and height, sizes
and tiles of info.json, the coordinates of a region, and the pixels. A TIFF
states it in tag 274 of each page's own image, and a JPEG, a PNG or a WebP in
its EXIF block, which in a PNG counts, as it does for libvips, where it is
before the
image data. Nothing reads one from a JPEG 2000 file, and a GIF, a BMP and a PNM
have none: they are served as stored. So is
a master whose orientation cannot be read, and `check` advises on it.

A JP2 is read where it lies on its reference grid, at any corner and sampling.
Where one component is subsampled more than another and the image's corner is
off its samples, `j2k` gives the first row or column the wrong colour: the
levels stop before the first one it does that to, and a master it does it to at
full size is rejected.

**Rejected, cleanly, with `check`-time advice:** old-style JPEG-in-TIFF (tag 6)
· a TIFF page with levels of gray, of RGB and of CMYK · a TIFF in CCITT Group 3
or in ZSTD, whose one decoder for the `tiff` crate is a C library · a TIFF of
CIELab colours, of a palette, or of 2-bit or 4-bit gray · a TIFF with alpha
after CMYK in JPEG, whose five samples to a pixel the decoder does not read,
beside gray whose zero is white, or beside another sample after gray · a TIFF
whose alpha is not the one sample after its colour that is said to be alpha, and
the first · a JPEG whose height is not in its header but after its image data
(DNL) · a lossless JPEG of three components that are not said to be RGB · a JPEG
of 12 bits a sample · a hierarchical JPEG · a BMP of 1, 2 or 4 bits to a pixel
whose rows end in padding, and not in run lengths · a BMP of 8 bits, or in run
lengths, without a palette · anything else outside the matrix. A tile or a strip
of a TIFF that is a lossless JPEG in arithmetic coding, or in Huffman coding of
luma and chroma, of two components or four, of subsampled ones, of ones in a
scan each, of several samples of each to a unit, or of more than the ten to a
unit that a scan may have, a JPEG of more than 8 bits a sample or a hierarchical
one, or a JPEG or a WebP of other sides than its own (but that the last strip
may be a JPEG as high as any other, whose rows past the image are dropped), is
rejected when it is read, as said below. A master's layout, every level's, is
settled when it is opened: one outside the matrix fails `check` and has no
info.json. A rejected master produces one error message, never a wrong image.
The message says what the master is and how to make a servable copy. It names
commands alone only for a kind of file whose copy the tests make by those
commands and compare with the right pixels, every one. For any other it says to
make the image 8-bit gray or sRGB first, and for a TIFF in tiles that libvips
does not read, to store it anew first. The same rule holds for a master that
decodes whole and is served but large, or is past the whole-decode ceiling.
These are told to be made plain first: a JPEG in CMYK or YCCK, a GIF whose frame
does not cover its screen or whose profile is followed, an animated WebP that
says it has no alpha, a BMP of 16 bits to a pixel or with masks for its colours,
and a PNM whose white is neither 255 nor 65535. A command that lays alpha over
white rounds to the nearest, as the server does. A TIFF that libvips makes has a
master's profile, bar a GIF's, and nothing else that says what the colours are,
so a PNG converted by its gamma or a JPEG by its EXIF block is told to be made
plain first; so is a master with a profile whose alpha a command would lay over
white before the colours are converted. Where a command changes the colour, as
from Lab, the right pixels are what libvips makes of the same colours stored at
the greatest depth a TIFF gives them. So Lab is named in 32-bit floats and as
8-bit ICCLab, and CIELab of 8 or 16 bits is told to be made plain first. The
commands have libvips read the master strictly, so that a part it cannot decode
ends them in failure and not in a black copy. Commands are joined by `&&`, but
on Windows by `, then:`, each to be run by itself, for Windows PowerShell has no
`&&`. A line for a POSIX shell is told there as words that say what it does. On
Windows a message whose commands have libvips read a JP2, a BMP, a PNM, a JPEG
XL, or a TIFF in ZSTD, adds that they need libvips' `all` build: the `web`
build, which its install page
names there, reads none of them. Neither build reads a JPEG in arithmetic
coding, so there the message for a plain one says to save it again without that
before the command. No tag of a TIFF says how its JPEG tiles are coded, so the
message for one of compression 7 says the same as a condition. `vips` does not
read the DNL JPEG either, nor a lossless JPEG in arithmetic coding, and no test
converts a JPEG of 12 bits a sample or a hierarchical one, so where one of these
is refused or is too large, its message says to export it again from its source.
The reference software of ISO/IEC 10918 reads the lossless one in arithmetic
coding, and the tests hold this server to pictures which that software wrote. In
a tile of a TIFF it is rejected: the judge of a TIFF is libvips, which does not
read it.

Where a lossless JPEG has no marker for its colour, `zune-jpeg` takes its three
components for luma and chroma, and libjpeg-turbo takes them for RGB. The decoder
does not say whether there was a marker, so one whose marker says luma and chroma
is rejected too. The command reads the first by libjpeg-turbo's rule, and ends in
failure on the second.

A master of a kind that decodes whole, whose image data is cut short, opens
where its header is whole, and every image request for it is an error, never a
picture with the missing part filled in. `zune-bmp` fills in most of what a BMP
lacks and does not say so, so the server notes itself whether the decoder read
past the end of the file. A WebP states its own length, and one that is shorter
does not open. Nor does a JPEG XL that is cut short. A JPEG that lacks only its
end marker is refused with
it: the decoder does not tell the two apart. One exception is a fault of
`zune-jpeg`: a progressive JPEG that is cut inside a scan and has a marker after
the cut is served, its missing data taken for zeros, and passes `check`, until a
release of the decoder refuses it ([#423]).

A BMP whose file says what cannot be is refused as corrupt, though `zune-bmp`
makes a picture of it: planes other than one, a palette larger than the room
before the pixels, a negative width, run lengths from the top row down, a colour
whose mask has no bits, a file or pixels shorter than its headers state, a run
length that goes outside the picture, or a pixel of a colour that the palette has
not. The last four are found when it is decoded, and the others when it is
opened.

Five kinds of BMP wait on a release of `zune-bmp` that reads them, and are
rejected until then: one in Huffman coding, one in run lengths of 24 bits, one of
64 bits to a pixel, one with its alpha's mask after a header of 40 bytes, and an
OS/2 bitmap array. The decoder takes the first for a BMP with masks and makes a
picture of its codes, so the server rejects it by name.

A sample of a BMP of other than 8 bits is served as its value times 255, divided
by the largest value of its width and rounded to the nearest, as the reference
pictures of bmpsuite are. `zune-bmp` repeats the bits instead, which is 1 from
that in many samples, so the server reads the pixels of a BMP of 16 bits, or of
32 with masks, by itself until a release corrects it.

`zune-bmp` reads the rows of a BMP of 1, 2 or 4 bits to a pixel one after another,
where the format ends each in padding to a multiple of 4 bytes. So one whose
rows have padding is rejected when it is opened, with a command: `vips` reads it
right.

A TIFF opens by its tags, and none says what kind of JPEG a tile is, or what
sides a JPEG or a WebP has. So one with tiles that are rejected opens and passes
`check`, as one with a damaged tile does. Each tile's frame header is read
before the tile is decoded, and a request that needs a rejected one is an error,
never a picture. The same holds of strips.

`zune-jpeg` reads a lossless tile of any three components at full resolution in
one scan, and calls every other but gray corrupt. Of luma and chroma nothing
says that its colours are right, for libvips does not read it. So a lossless
tile is served in the shapes held to libvips's pixels, and refused by name in
any other. Where libvips reads it, as it does CMYK, and RGB subsampled, in a
scan to each component or with several samples of each to a unit, the message
has the command. Where it does not, as luma and chroma, alpha after a colour, or
more samples to a unit than a scan may have (ITU-T T.81, B.2.3), the message
says to export the master again from its source.

A JP2 that lacks a whole tile is rejected when it is opened, though its
codestream ends as it should: the decoder would make the tile gray and not say
so. A tile that is there with no data is the decoder's to judge.

A JP2 whose codestream cannot be followed from one marker to the next, as when a
segment of its main header states a wrong length, is rejected when it is opened
too. The decoder may read such a segment by its content alone, where OpenJPEG
and JasPer refuse the file.

A TIFF may have a sample past its colour of which it says nothing
(`ExtraSamples` 0). Its colour is served and that sample dropped, except where
the tiles hold whole pixels and are stored with a predictor or compressed with
LZW. The `tiff` crate decodes the first wrongly and fails on some tiles of the
second, so such a master is rejected. An alpha that is the first sample after the
colour is not dropped, and is read right in both.

So is a TIFF rejected that the crate reads wrong, or not at all, by what its tags
say:

- one whose bits are in the other order (`FillOrder` 2), a tag it does not read.
  The bits of a JPEG have one order, so one in JPEG is served;
- one that states a predictor in a compression other than LZW and deflate, which
  has none: the crate undoes what was never done;
- one with a predictor of 1-bit samples;
- one with a tile or a strip past the crate's limit for a decoded chunk, 256 MiB,
  counted at its whole width whatever the image's, and at the rows it holds;
- one with a tile or a strip over 16,384 pixels on a side in JPEG or in WebP, or
  over 65,535, the rows it is declared to have counted, in CCITT Group 4.

A JPEG XL has no levels, so a request decodes its region at full size, and the
master lists no tiles. Its decoder turns it as the file says it is viewed. A
lossy one is stored in the format's own colour space, and the decoder makes sRGB
of it, as it does of a lossless one that states its colours without a profile. A
lossless one with a profile is converted by that, as a master of any other kind
is, and so is a JPEG that was repacked as a JPEG XL, which is lossy and stays in
the colours of its profile. One in CMYK has a profile always, and stores the
light that each ink leaves, black among the channels beside its colours. The
crate's own use of `moxcms` stays off: it would turn on the SIMD paths of the
one copy there is.

A command makes a pyramid of a lossless one that is in sRGB or has a profile. One
that is lossy, that states other colours without a profile, that has alpha
beside a profile that is followed, that is in CMYK, or whose colours are
multiplied by their alpha is told to be made a pyramid from its source.

The memory a decode of one takes depends on the file: how it is coded, its
depth, and the channels it has beside its colours, each of which the decoder
makes a buffer for. So the whole-decode ceiling is held to by the decoder's own
count of what it allocates, and not by a count of pixels: three bytes for each
pixel of the ceiling, for each decode by itself. A file whose headers alone take
more does not open, and a request that does is refused, with the remedy that
`check` advises.

## Quality regime

- **Spec-derived property tests** on URL grammar and canonicalization (including
  float-formatting rules); parse↔print round-trips. The same random requests are
  served from sound masters, and held to the pixels and the size asked for.
- **Golden-tile corpus**, compared pixel for pixel: exactly, or within a stated
  tolerance where the reference is another decoder — codec/resample regressions
  cannot land silently. Test masters, and the reference decoders' output for
  them, are committed under `tests/fixtures/`; its `PROVENANCE.md` records the
  tool and command behind each — **dev-time fixture generation is exempt from
  the zero-C doctrine, which governs the shipped product only.**
- **Differential decoding:** the goldens hold `j2k` to OpenJPEG, and the JPEG in
  a TIFF to libjpeg, on committed masters; disagreement is a test failure. Every
  week `mise run audit:decoders` puts every tracked master to a vote, those the
  nightly fuzz run kept included. Classic JPEG 2000 has three decoders that
  share no code: `j2k`, OpenJPEG and JasPer. HTJ2K has two opinions, `j2k` and
  OpenJPEG, whose HTJ2K decoder is by the author of OpenJPH. JPEG has three
  decoders: `zune-jpeg`, libvips, which reads it by libjpeg-turbo, and the
  reference software of ISO/IEC 10918, from the hash-locked project in
  `tools/jpeg-reference`. libvips reads no lossless JPEG in arithmetic coding, so
  the reference software judges one alone. Every other kind has two, this
  server's decoder and libvips. A master is judged whole, as the picture this
  document says is served.
  - Two pictures are equal at every sample where the master's coding is lossless
    and its samples are not luma and chroma, within 1 otherwise. Where a colour
    is converted they are within 2 for samples of 8 bits, 3 for those of 16, and
    6 for CMYK. The first two are how far libvips is from exact arithmetic, and
    the 1 that this server is. The vote says how that is read from a file of
    each kind, and does not compile with one left out. A TIFF in a compression
    it does not hold fails the audit.
  - The reference software of JPEG judges the components of a master as they are
    decoded, before a colour is converted, chroma is enlarged or the picture is
    turned. So one measure holds for every JPEG, whatever its colours are: each
    component stored at full size is within 1 at every sample, what ITU-T T.83
    allows a decoder, and equal where the coding is lossless. One that is
    subsampled is not held to it: how it is enlarged is each decoder's choice.
    libvips judges the picture that is served, as above. The two answer
    different questions, and are not held to each other.
  - The audit fails on a picture the references do not make, and on a master
    that both references of classic JPEG 2000 refuse and this server serves.
    Where those two differ from each other there is no verdict, and it says so.
  - A JPEG has another rule, for its two judges are asked different questions.
    The audit fails where either differs from this server, and where neither
    agrees with it. Where one agrees and the other has no opinion, they agree.
    Where one agrees and the other refuses the file, there is no verdict. One
    has no opinion only of a kind of file that the vote names before it asks:
    libvips of a lossless JPEG in arithmetic coding, and of colours it takes for
    sRGB. A judge that did not judge a master is named, with its reason or its
    words.
  - A reference has no opinion of a master that it reads and its tool gives no
    right picture of: JasPer writes no subsampled JP2, and libvips reads a PNG's
    colour from an ICC profile alone. The other then judges alone, or the audit
    says that there is no opinion. It says so too of a master of more than
    268,435,456 pixels, which is decoded by nobody: that is the most this server
    holds whole, unless it is told otherwise.
- **Official IIIF validators** (v3 + v2) run in the gate on every pull request,
  against the built server, in one job on each platform
  (`test:conformance-iiif`) with a test for each API version at each compliance
  level and with its optional features, and every week
  against the published image of the current release (`mise run
  audit:iiif-validate`). Those public runs are the evidence — conformance as
  verifiable fact, not README claim; a release carries no copy of it. The
  validator comes from the main branch of the `IIIF/image-validator` git repo,
  at the commit `tools/iiif-validator/uv.lock` holds — the PyPI package is stale
  (2019). A run passes when exactly the tests that are broken in the validator
  itself fail ([#351]), and each of those is of the optional features: at levels
  0, 1 and 2 none is expected to. The validator is the conformance *floor*: one
  leg of three (validator = spec conformance, goldens = pixel correctness,
  property tests = grammar correctness, and random requests on sound masters
  held to the size and the pixels asked for).
- **Fuzzing as the security posture:** `cargo-fuzz` targets for the URL grammars
  of both API versions, identifier resolution, every decoder boundary with the
  image request taken from the input too, and the front door: a whole HTTP
  request handed to the function the listener calls. They run every night under
  AddressSanitizer. **OSS-Fuzz enrollment lands after M8** — it requires the
  public name (moved from M7; enrolling under a placeholder then renaming is
  churn in a third-party repo).
- **Supply chain (the monumental-archive gate discipline):** committed lockfile
  · `cargo-deny` (advisories + licenses) · build inputs pinned by digest ·
  reproducible builds · SBOM per release · releases signed by the organisation's
  signer · `FROM scratch` image containing one static binary, the licence texts
  of this repository and of what is compiled into the binary, and a certificate
  bundle.
- **Benchmark honesty, with numbers:** what is timed is listed once, in
  `speed.toml`: requests on a committed master of every kind the server opens,
  and every output format as a tile, as a whole photograph and at the largest
  size the default limits allow. A kind or a format without a case fails a test.
  `mise run bench` times them from opening the master to the encoded response,
  compares them with nothing and holds them to no limit. Four scheduled checks
  time a server over HTTP. `mise run audit:speed` compares every case with the
  last release, both built and timed on one machine, and is red past 1.25 times
  as long. `mise run audit:formats` compares the output formats with each other,
  for what was slow when it first shipped: one picture at one size, red on a
  format that takes more than 4 times what JPEG takes. `mise run audit:load`
  asks for more than the server admits, and is red on any answer but a 200, or a
  503 with `Retry-After`; the figures it prints are held to nothing.
  `mise run audit:scoreboard` times the server beside others anyone can run, as
  [bench/scoreboard.md](bench/scoreboard.md) says, and is red on a missing
  figure, never on a row this server loses. The M2 comparison with libvips, the
  gate it was held to and its result are a dated record,
  [bench/libvips-gate.md](bench/libvips-gate.md). The M0 allocator bench came
  first so that the comparison measured our pipeline, not musl's malloc.

## Maintenance policy

The IIIF scope is fixed, and so is a list of things refused in advance, each by
name. Everything else is decided on its merits, in an issue.
Both lists are kept in one place, `MAINTENANCE.md`, under
[What is fixed, and what is not](../MAINTENANCE.md#what-is-fixed-and-what-is-not).
The scope can be fixed because the upstream spec is itself frozen.

Not claimed: that the code stands still. A network server parsing untrusted
bytes always needs security response and dependency bumps. The honest residual
is the tracked class above — advisories demoted by memory safety from RCE-class
to mostly DoS-class, handled as Renovate bumps with occasional 0.x API
absorption.

**A quiet repository must not look abandoned.** `MAINTENANCE.md` states the window
within which an advisory is answered. The visible heartbeat — merged Renovate
PRs, signed patch releases, green scheduled CI — is what tells adoption
committees the project is looked after.

> **AMENDED 2026-08-21 — the contributor agreement is withdrawn.** The
> repository was imported into the `monumental-archive` organisation
> (`.github#671`), whose contribution attestation is the Developer
> Certificate of Origin and which operates no contributor licence
> agreement. `CLA.md` and the CLA-assistant integration are deleted.
> Everything below that names a CLA is the 2026-07-26 decision as it was
> made and is left standing as the record; what is true now is that
> contributors sign off with `git commit -s`, keep their copyright, and
> grant no relicensing right. What that means for the "alternative terms
> on request" position is the owner's to decide and is not decided here:
> every human commit in this repository is still the copyright holder's
> own (measured 2026-08-21 — 91 of 97, the rest Renovate's), so nothing
> about today's tree is foreclosed; it is future outside contributions
> that would arrive AGPL-only. The AGPL-3.0-only licence itself is
> unchanged. See `docs/licensing.md`.

## Milestones

- **M0 — skeleton + spikes + the seam.** Workspace (3 crates, workspace-wide
  `forbid(unsafe_code)`), CI (Linux x86/ARM on public-repo free runners incl.
  arm64), licensing (AGPL-3.0-only LICENSE file; individual CLA — Apache
  ICLA-derived text granting the maintainer relicensing rights — enforced on
  every external PR via the CLA-assistant GitHub app), tooling standup (mise,
  Task, Renovate, lefthook, cargo-deny — pattern-match the edtf and
  monumental-archive repos). Typed URL grammar, property-tested. **The
  source-read seam defined in `core` from day one** (now `Read + Seek`, see
  Architecture). info.json for one
  local TIFF. One real tile decoded → resized → encoded. Official validator
  wired from git. Allocator bench (musl vs mimalloc). **Object-store
  mini-spike:** S3 range-read latency profile against Hetzner (not built,
  [#424]); metadata-cache sizing data. **SPIKE 1 (reduced scope — capability
  already confirmed from tiff 0.11.3 source):** correctness/perf goldens for
  JPEG-in-TIFF pyramid tiles, esp. subsampled YCbCr. **SPIKE 2 (redefined):**
  `j2k` vs OpenJPEG goldens — byte-level correctness and the region-at-scale
  perf gate on multi-gigapixel pyramidal JP2s; verify decomposition-level
  metadata exposure (else write our ~50-line SIZ/COD parse); pin rayon to pool
  sizing. Failure → vendored-FFI OpenJPEG behind the codec trait (documented
  Plan B; cheap reversal at this stage only).
- **M1 — v3 level-2 conformance, one source format.** Full grammar, canonical
  URIs, CORS/conneg/base-redirect, error semantics. Validator green.
- **M2 — source-format matrix.** The full matrix above; ICC via moxcms; golden
  corpus + differential JP2 rig established, and the
  weekly vote of every decoder against its references; libvips bench against
  the gate [its record](bench/libvips-gate.md) states.
- **M3 — v2.1 endpoint.** Translation layer; all 18 features; v2 validator
  green.
- **M4 — object_store sources.** S3-compatible custom endpoint (Hetzner) as a
  first-class test (not built, [#424]); GCS and Azure, each tested against its
  emulator; ranged reads through the bounded source cache. (The seam
  already exists — this milestone adds backends, not architecture.)
- **M5 — HTTP caching correctness.** ETags (definition above), conditionals,
  immutability — headers, not machinery.
- **M6 — completionist sweep.** Arbitrary rotation;
  `tif`/`jp2`/`gif`/`pdf`/`webp-lossless` outputs — each landing with its
  goldens and fuzz targets. After M6 the entire compliance table is shipped.
- **M7 — hardening.** Local fuzz burn-in, limit tuning, load-tested
  backpressure.
- **M8 — naming + packaging + launch.** Name sweep and decision; org
  creation/transfer; static binaries (published with each release, see [The
  deliverable](release-engineering.md#the-deliverable)); scratch image; trust bundle
  (SBOM, reproducible-build verification, cosign); docs and deployment recipes
  (proxy auth, CDN, TLS); **OSS-Fuzz enrollment under the real name**. First
  public announcement happens here and not before.

## Non-goals

What this server refuses is the first list of
[What is fixed, and what is not](../MAINTENANCE.md#what-is-fixed-and-what-is-not).

**Layer discipline reminder:** IIIF is a family. This engine is the Image API
box only — the pixel layer. Manifests (Presentation API) come from the
application that owns the objects; viewers are embedded JavaScript consuming
both. Deep-linking citations to pages/regions (canvas URIs, `#xywh`, Content
State) is manifest/application territory and works with any conformant image
server, including this one.

## Open items

**Product name and domain** — parked until M8 by explicit decision. Until then:
no *announcement*. Registry publication was unblocked for the image and binaries
on 2026-08-01 (see the amendment at the top); crates.io publication is refused
permanently, independent of naming.

The M0 items are closed, each with its record:
[SPIKE 1](spikes/spike1-jpeg-in-tiff.md), JPEG-in-TIFF correctness;
[SPIKE 2](spikes/spike2-j2k-vs-openjpeg.md), `j2k` against OpenJPEG, which left
Plan B unused; and the [allocator bench](spikes/alloc-bench.md).

## Appendix — evaluation record (2026-07-26)

Crate sources downloaded from crates.io and inspected directly; findings above
rest on these versions: `j2k`/`j2k-native` 0.7.5 · `hayro-jpeg2000` 0.4.0
(the ancestor of `j2k-native`, so no second opinion of it) ·
`dicom-toolkit-jpeg2000` 0.5.0 (eliminated: whole-frame only) · `openjp2` 0.6.1
(dropped) · `tiff` 0.11.3 · `zune-jpeg` 0.5.15 · `png` 0.18.1 · `image-webp`
0.2.4 (encoder verified) · `moxcms` 0.9.0 (selected; 0.8.1, which `j2k` pins, is
what is built) · `qcms` 0.3.0 (rejected) · `fast_image_resize` 6.1.0 ·
`jpeg-encoder` 0.7.0 · `gif` 0.14.2 · `object_store` 0.14.1 · `hyper` 1.11.0 ·
`tokio` 1.53.1. Validator: `IIIF/image-validator` git (PyPI package stale at
2019). v2.1 feature names enumerated from `iiif.io/api/image/2.1/compliance/`.

[#351]: https://github.com/monumental-archive/iiif-server/issues/351
[#423]: https://github.com/monumental-archive/iiif-server/issues/423
[#424]: https://github.com/monumental-archive/iiif-server/issues/424
[#626]: https://github.com/monumental-archive/iiif-server/issues/626
