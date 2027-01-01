# iiif-server (working name)

<!-- badges:begin -->
[![ci](https://github.com/monumental-archive/iiif-server/actions/workflows/ci.yml/badge.svg)](https://github.com/monumental-archive/iiif-server/actions/workflows/ci.yml)
[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/monumental-archive/iiif-server/badge)](https://scorecard.dev/viewer/?uri=github.com/monumental-archive/iiif-server)
[![SLSA build](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2Fmonumental-archive%2Fiiif-server%2Flevels%2Fiiif-server%2Fbuild.shield.json)](https://raw.githubusercontent.com/monumental-archive/iiif-server/levels/iiif-server/build.report.json)
[![SLSA source](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2Fmonumental-archive%2Fiiif-server%2Flevels%2Fiiif-server%2Fsource.shield.json)](https://raw.githubusercontent.com/monumental-archive/iiif-server/levels/iiif-server/source.report.json)
[![SLSA dependency](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2Fmonumental-archive%2Fiiif-server%2Flevels%2Fiiif-server%2Fdependency.shield.json)](https://raw.githubusercontent.com/monumental-archive/iiif-server/levels/iiif-server/dependency.report.json)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/16735/badge)](https://www.bestpractices.dev/projects/16735)
[![OpenSSF Baseline](https://www.bestpractices.dev/projects/16735/baseline)](https://www.bestpractices.dev/projects/16735)
[![REUSE status](https://api.reuse.software/badge/github.com/monumental-archive/iiif-server)](https://api.reuse.software/info/github.com/monumental-archive/iiif-server)
[![license](https://img.shields.io/badge/license-AGPL--3.0--only-blue)](LICENSES/)
[![coverage](https://codecov.io/gh/monumental-archive/iiif-server/branch/main/graph/badge.svg)](https://codecov.io/gh/monumental-archive/iiif-server)
[![DOI](https://zenodo.org/badge/DOI/10.5281/zenodo.24267359.svg)](https://doi.org/10.5281/zenodo.24267359)
[![release](https://img.shields.io/github/v/release/monumental-archive/iiif-server)](https://github.com/monumental-archive/iiif-server/releases/latest)
[![ghcr iiif-server](https://img.shields.io/badge/ghcr.io-monumental--archive%2Fiiif--server-blue)](https://github.com/orgs/monumental-archive/packages/container/package/iiif-server)
[![image](https://img.shields.io/badge/image-%3C28.5%20MB-blue)](mise-tasks/image/check)
[![IIIF 3.0](https://img.shields.io/badge/IIIF%203.0-official%20validator,%20every%20PR-blue)](crates/server/tests/conformance_iiif_3_optional.rs)
[![IIIF 2.1](https://img.shields.io/badge/IIIF%202.1-official%20validator,%20every%20PR-blue)](crates/server/tests/conformance_iiif_2_optional.rs)
[![fair-software](https://img.shields.io/badge/fair--software.eu-%E2%97%8F%20%E2%97%8F%20%E2%97%8F%20%E2%97%8F%20%E2%97%8F-green)](https://fair-software.eu)
<!-- badges:end -->

A complete, correct, boring implementation of the [IIIF Image
API](https://iiif.io/api/image/3.0/) — **3.0 and 2.1, level 2 plus the
entire optional feature table** — as one static binary. Pure Rust
including JPEG 2000/HTJ2K decode; **zero C parses untrusted input
anywhere in the product**; stateless; its IIIF scope fixed.

```bash
docker run --rm -p 6363:6363 -v ./masters:/imageroot:ro \
    ghcr.io/monumental-archive/iiif-server
```

```bash
iiif-server serve s3://bucket/prefix --endpoint https://objects.example.com
```

The image is one static binary, a certificate bundle and the licence
texts, on nothing else — no shell, no package manager, no distro. At
v0.5.0 it is 7 to 9 MB to pull and 15 to 23 MB unpacked, by architecture,
against the incumbent's 769 MB. The licence texts of what is compiled into
the binary come with the next release, and are 3.3 MB unpacked.
That comparison is a gate, not a boast: every release builds the image
per architecture and refuses to publish one over 28.5 MB unpacked, on the
bytes pulled back from the registry as well as the local build.

**Every release is the image and a binary for each platform the tests run
on:** Linux on x64 and arm64, macOS on arm64, Windows on x64, and macOS on x64
beside them. The binaries are on the [releases
page](https://github.com/monumental-archive/iiif-server/releases), from the
first release after 0.3.4, and for Windows after 0.4.1. Both are signed with
build provenance you can verify: [the
image](docs/deployment.md#verifying-what-you-pulled), [a
binary](docs/deployment.md#a-binary). There is no installer script.
Recipes, including a hardened compose file,
are in [docs/deployment.md](docs/deployment.md).

That is the whole configuration story: one root or several named ones,
numeric limits, JPEG quality, pool sizing. No properties file, and no
switch for a part of the IIIF surface — capability is baked in and
info.json is generated from what the binary actually does, identical for
every image.

## What ships

| Surface | Status |
| --- | --- |
| Image API 3.0, level 2 + all optional features | official validator's 3.0 suite at every level, on every pull request and weekly against the published image² |
| Image API 2.1, all 18 named features | official validator's 2.x suite at every level, on every pull request and weekly against the published image² |
| Regions: `full`, `square`, px, `pct:` | complete |
| Sizes incl. every `^` upscaling form | complete |
| Rotation: 90° steps, mirroring, arbitrary angles | complete (transparent corners on PNG/WebP) |
| Qualities: `default`, `color`, `gray`, `bitonal` | complete |
| Outputs: `jpg png tif gif jp2 pdf webp` | complete (webp lossless-only — the one asterisk¹) |
| Sources: TIFF, tiled or untiled (incl. JPEG-in-TIFF, each page of several, WebP tiles, CMYK, alpha and 1-bit scans), JP2, JPH (HTJ2K), a bare codestream of either coding, plain JPEG/PNG, GIF, WebP, BMP, PNM (binary PGM/PPM), JPEG XL | complete |
| Colour: every master converted to sRGB by the profile, the PNG chunks or the EXIF block that says what its colours are | complete |
| Orientation: a TIFF, JPEG, PNG or WebP stored turned or mirrored served as its orientation tag says it is viewed | complete |
| Local filesystem, S3-compatible object stores, Google Cloud Storage, Azure Blob Storage | complete |
| ETags, conditionals, CORS, content negotiation, canonical links | complete |
| Bounded decode pool with honest backpressure (503 + Retry-After) | complete |
| `/healthz`, Prometheus `/metrics` | complete |
| `iiif-server check` — inspection of masters, on disk or in a bucket, with copy-paste fixes | complete |

¹ The lossy encoder of `image-webp` 0.2.5, the version in the lock, writes
wrong pictures, so valid `image/webp` is served losslessly, at larger byte
sizes, until a release corrects it:
[#626](https://github.com/monumental-archive/iiif-server/issues/626).

² Four of the validator's tests are themselves broken and are expected to
fail, by name:
[#351](https://github.com/monumental-archive/iiif-server/issues/351) lists
them. The gate is green only when exactly those four fail, so one that
starts to pass is red until its entry is deleted.

## Why it stays complete

The specification does not move (3.0 unchanged since 2020, 2.1 since 2016;
codecs are frozen file formats), so *complete* is reachable. The IIIF
scope is fixed: the Image API 3.0 and 2.1, the output formats the
specification names, and a short list of things refused by name.
Everything else, such as which masters are served, is decided on its
merits. `MAINTENANCE.md` holds both lists, under
[What is fixed, and what is not](MAINTENANCE.md#what-is-fixed-and-what-is-not).

The work that never ends is a tracked dependency class of sixteen crates, all
pure Rust, handled as routine bumps. The response window for advisories is
in [MAINTENANCE.md](MAINTENANCE.md) too.

Correctness is enforced three ways: the **official IIIF validators**
run against the built server on every pull request, both API versions
(`crates/server/tests/conformance_iiif_*.rs`), and against the published image
of the current release on the Monday audit cron
(`mise run audit:iiif-validate`), **golden/differential tests** pin
pixels against libvips, libjpeg, and OpenJPEG — bit-exact where the math
says bit-exact — with a weekly vote of independent decoders over every
tracked master (`mise run audit:decoders`), and **property tests**
cover the grammar (parse↔print round-trips, canonicalization, totality)
and random requests served to pixels. The
differential/fuzz rig has caught and contained three real defects
before any user could hit them — two upstream decoder bugs and
a 25 GB decompression bomb
([session report](docs/session-report-2026-07-26.md)).

How fast this is beside the other servers is measured every week, and
the table includes the rows this server loses: it is in the summary of
each [own-audits run][scoreboard], and
[docs/bench/scoreboard.md](docs/bench/scoreboard.md) says how it is made.

[scoreboard]: https://github.com/monumental-archive/iiif-server/actions/workflows/own-audits.yml

## Stability

What a release promises is in
[surface.snapshot.txt](surface.snapshot.txt), a line for each thing:

- each command, and each flag of `serve` and `check` with its variable and
  its default;
- each route, by its method and the pattern of its path;
- each kind of refusal, and the status it is answered with;
- each version of the Image API, its compliance level, and the formats,
  qualities and features its info.json lists;
- each metric of `/metrics`, by its name and its type;
- each kind of master that is served;
- the container's entrypoint, command, user and exposed port.

A test writes that file from the code, and from the `Dockerfile`, and holds
both to it. A release that changes or loses a line is a major version, or a
minor one before 1.0.0. A line that is added breaks nothing.

What is not promised, and may change in any release:

- the bytes of an image, which change when a decoder or an encoder is
  corrected;
- the info.json of any one master beyond what is listed above, such as its
  sizes and its tiles;
- the words of an error, or of what `check` prints;
- a line of the log.

A kind of master that is refused today has no line, so a later release may
serve it. [MAINTENANCE.md](MAINTENANCE.md#what-a-version-number-promises)
says what else a version number covers.

## Building and developing

Toolchain is pinned with [mise](https://mise.jdx.dev): build with the
stable Rust [mise.rust.toml](mise.rust.toml) names. No crate here is published, so
none promises to build on an older one.
CI, linters and release machinery are the organisation's, consumed from
[monumental-archive/.github](https://github.com/monumental-archive/.github)
— this repository carries callers of its workflows, and files the
organisation generates from [.github/canon.toml](.github/canon.toml).

Once per clone, trust the configuration, then install the tools and the
git hooks:

```bash
mise trust
mise install
mise x lefthook -- lefthook install
```

Then run the checks:

```bash
mise run ci                  # exactly what CI runs, same tools, same order
mise run audit:iiif-validate # official IIIF validators against an image
```

A task installs the tools it needs the first time it runs. To run cargo
yourself, in the same toolchain, install that once and start cargo through
mise:

```bash
MISE_ENV=rust mise install
MISE_ENV=rust mise x -- cargo build
```

A bare `cargo build` or `cargo test` at the root covers the three shipped
crates, `iiif-core`, `iiif-server` and `iiif-sources`. `mise run test`
covers the whole workspace, the test tooling and the fuzz harness too.

On every pull request the test suite runs on x86-64 Linux, arm64 Linux,
arm64 macOS and x86-64 Windows, the platforms [shards.toml](shards.toml)
names.

The workspace is `#![forbid(unsafe_code)]` throughout, clippy runs at
every group including `restriction` with `-D warnings` and no `allow`
attributes, and every dependency is permissively licensed (enforced by
`cargo deny`). See
[docs/design-spec.md](docs/design-spec.md) — the founding document this
build follows.

Contributing, the code of conduct, governance, support and the security
policy are the organisation's and are served from
[monumental-archive/.github](https://github.com/monumental-archive/.github) for every repository in it: this one
carries no copy to drift. Contributions are signed off under the DCO
(`git commit -s`), which the gate enforces.

Repo-specific reading: [docs/roadmap.md](docs/roadmap.md) (what this
will and will not do) and
[docs/assurance-case.md](docs/assurance-case.md) — the threat model,
trust boundaries, and the argument that this server's security property
actually holds.

Deployment recipes (CDN caching, forward-auth, systemd):
[docs/deployment.md](docs/deployment.md).

## Status

The founding spec's engineering milestones are built and continuously
verified, except what the roadmap lists under
[Will do](docs/roadmap.md#will-do).

Releases are signed and published through the organisation's release
path: a versioned, multi-architecture image, proved against the bytes
pulled back from the registry, and a binary for each platform. Each is
built and checked on native hardware, signed and attested by the org
signer. **Product naming and the first
announcement remain deferred to the launch milestone**; publishing under
the working name is deliberate, because a GHCR path can be renamed later
at the cost of one line in a consumer's compose file, whereas the
repository that builds and signs the artifacts is what a verification
policy actually names. Nothing is published to crates.io, permanently —
the reasoning is in
[docs/release-engineering.md](docs/release-engineering.md).

## Licensing

Licensed [AGPL-3.0-only](LICENSE). Running it — including as a public
service, at any scale — obliges you to publish nothing. The network clause
applies only if you *modify* the server and offer your modified version
over a network, and then only to the users of that service.

It does not reach your viewer, manifests or discovery layer: those talk to
this server over HTTP as separate processes, so they keep whatever licences
they already have, proprietary included. That is the question most AGPL
hesitancy turns out to be about.

Alternative terms, including commercial, are available. Open an issue to
ask.

The full FAQ, including why AGPL rather than a permissive licence, is
[docs/licensing.md](docs/licensing.md).
