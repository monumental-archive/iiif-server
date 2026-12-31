# Maintenance policy

## What is fixed, and what is not

What is fixed is the scope of IIIF this server implements, and a short
list of things refused in advance. The scope can be fixed because the
specification is: IIIF Image API 3.0 has been unchanged since 2020, 2.1
since 2016. This section is the only place the list is kept; every other
document links here.

### Fixed

Each of these is refused by name. Changing one is a decision about the
product's scope, made by the owner in an issue of its own.

- **The APIs:** the IIIF Image API 3.0 and 2.1, and no other: not Image
  API 1, not the Presentation API, no manifests, no viewer.
- **The output formats:** the table the specification enumerates, and no
  AVIF or JPEG XL output.
- **No access control in the server.**
- **Nothing said or configured for one image alone:** no `rights` or
  attribution in `info.json`, no per-image settings.
- **No video or PDF as a source.** Extracting pages is the ingesting
  application's job, done once at ingest.
- **No scripting, no cache of derivatives, no TLS served by the
  process.**
- **No master that only a C library can decode.** No C parses untrusted
  input, which is why AVIF and HEIC masters are not served.
- **Nothing published to crates.io.** The reason is in
  [docs/release-engineering.md](docs/release-engineering.md#why-not-cratesio).
- **No switch that turns a part of the IIIF surface on or off.**

The reasons for four of them, written down now so future refusals are
quotes, not debates:

- **AVIF / JPEG-XL output: refused in advance.** Spec-legal via
  `extraFormats`, and exactly how scope-frozen projects die. We ship the
  spec's enumerated table; modern-format transcoding is the CDN layer's
  business.
- **Auth in the engine: refused.** Access control is the reverse proxy's
  job (`auth_request` / forward-auth pattern; recipe in
  [docs/deployment.md](docs/deployment.md)). The seam exists if reality
  overrules.
- **Presentation API, manifests, viewers: refused.** This engine is the
  Image API box only — the pixel layer. Manifests come from the
  application that owns the objects; viewers are embedded JavaScript
  consuming both.
- **`rights`/attribution in info.json: refused.** Per-image metadata
  requires per-image config, violating both zero-config and
  identical-info.json-for-every-image. Rights statements belong to the
  Presentation manifest owned by the application.

### Not fixed

Each of these is decided on its merits, in an issue:

- which masters are served: a kind of file a decoder in Rust reads right;
- what a dependency already shipped offers: a faster path, a safer
  setting, a capability;
- options for whoever runs the server that turn no part of the IIIF
  surface on or off: logging, binding, limits, caching, the quality of an
  output;
- speed, memory, documents and tests.

## What is NOT claimed

Not that the code stands still. A network server parsing untrusted bytes
always needs security response and dependency bumps. The honest residual
is the **tracked dependency class** — `hyper`, `tokio`,
`tokio-io-timeout`, `rustls`, `object_store`, `tiff`, `zune-jpeg`,
`png`, `j2k`, `moxcms`, `kamadak-exif`, `gif`, `image-webp`, `zune-bmp`,
`zune-ppm`, `jxl-oxide` — all pure Rust, which demotes decoder
advisories from RCE-class to mostly DoS-class. They are handled as
Renovate bumps with occasional 0.x API absorption: a handful of
interventions a year, mostly auto-merged. That — not "zero maintenance"
— is the claim.

Two of them read a part of a master and not its pixels: `moxcms` its colour
profile, and `kamadak-exif` its EXIF block. `image-webp` decodes the WebP
tiles of a TIFF as it does a WebP.

One correction to an earlier version of that list, found by generating an
SBOM from the shipped binary rather than by reading the design spec.
`webpki-roots` is not a dependency: `reqwest` 0.13 removed the
bundled-roots option and every rustls path now resolves to
`rustls-platform-verifier`, so the container image ships a certificate
bundle as a file instead — see
[docs/release-engineering.md](docs/release-engineering.md).

Everything else (`fast_image_resize`, `jpeg-encoder`, `color_quant`, `lru`, the
hand-rolled PDF writer, all geometry math) is **pin-forever**: pure
compute that never sees hostile bytes and is never forced to update. A pin
there moves for a release that corrects what the crate computes.

## What a version number promises

Versions follow semver over a **stated surface**, because "follows semver"
means nothing until you say what it covers:

- **Covered:** the HTTP surface (IIIF endpoints, response semantics,
  headers), the commands, the CLI flags and their variables, the names and
  types of the metrics, the kinds of master served, and the container
  contract (entrypoint, default bind address, exposed port, user).
- **Not covered:** the bytes of an image, the info.json of any one master
  beyond what every one lists, the words of an error or of `check`, log
  format, metric values, and internal Rust APIs — nothing in this workspace
  is published to a registry, so there is no library API to promise anything
  about.

What of this one line can hold is in
[surface.snapshot.txt](surface.snapshot.txt), which a test writes from the
code, and from the `Dockerfile` for the container contract. A release that
loses a line of it is a breaking one, whatever its commits say. The README's
[Stability](README.md#stability) section says what its lines are.

Tag policy: version tags are immutable; `0.1` and `0` float forward to the
newest release in their range; `latest` tracks the newest release. Pin a
digest for deployments and a version tag for everything else.

**1.0 is not a routine increment.** It is the commitment to the scope
fixed above, made deliberately and once. Pre-1.0 a breaking change bumps
the minor version, and the release tooling is configured so that reaching
1.0.0 by accident is impossible.

## Response window

Security advisories against the tracked class are triaged within **7
days** and released as signed patch releases. The visible heartbeat —
merged Renovate PRs, signed patch releases, green scheduled CI — is what
tells adoption committees the project is looked after.

## Licensing

AGPL-3.0-only, and permanently available as such. Alternative terms are
offered alongside the AGPL, never in place of it.

The three questions an adoption committee asks — does running it oblige us
to publish anything, does it reach our viewer, can we get other terms — are
answered at [docs/licensing.md](docs/licensing.md). The short answers are
no, no, and yes.

## The security property

**Zero C parses untrusted input, anywhere in the product.** Request URLs
are hostile (fuzzed grammar, identifier resolution and whole requests at
the front door); source masters are operator-curated and semi-trusted —
a malicious master is an availability problem, not RCE, because every
decoder is memory-safe Rust. The optional mimalloc allocator and the
ring crypto cores are C that parses nothing, though ring's does run over
bytes from the network; the headline survives audit precisely because it
is stated this carefully.
