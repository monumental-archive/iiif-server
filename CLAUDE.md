# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working
with code in this repository.

## What this is

A complete implementation of the IIIF Image API (3.0 + 2.1, level 2 plus
all optional features) as one static Rust binary. Pure Rust including
JPEG 2000/HTJ2K decode; zero C parses untrusted input anywhere in the
product. The C it does ship is trusted compute, in two dependencies: the
allocator (`mimalloc`) and the TLS crypto provider (`ring`).
AGPL-3.0-only; contributions are signed off under the DCO, and there is
no contributor agreement.

The IIIF scope and the refusals listed in `MAINTENANCE.md`, under
[What is fixed, and what is not](MAINTENANCE.md#what-is-fixed-and-what-is-not),
are fixed, and everything else is decided on its merits, in an issue. The
design and its reasons are in [docs/design-spec.md](docs/design-spec.md).

## Governance: this repository conforms, it does not decide

`monumental-archive/.github` is the org's conformance root and the only
authority on tooling, CI, releases and settings. Its CLAUDE.md,
`docs/migration-playbook.md`, `docs/release.md` and `scaffold/` are the
shape; this repository carries the smallest possible footprint of it and
adapts to the canon, never the reverse.

Concretely, and this is the thing to internalise before changing
anything here:

- **There is no repo CI.** `.github/workflows/ci.yml` is a
  caller of the shared org gate, pinned by SHA. The linters, their
  versions and their settings arrive with that pin.
- **The canon writes its own files here.** Every workflow, `lefthook.yml`,
  `.github/CODEOWNERS`, `.miserc.toml`, `mise.linux.toml`,
  `.config/mise/conf.d/canon.toml`, `.claude/settings.json`,
  `SECURITY-INSIGHTS.yml`, `renovate.json`, the top of `.editorconfig`,
  of `mise.toml` and of each `mise.<env>.toml`, down to the marker line,
  and this file's "Code standard" section are generated.
  Change `.github/canon.toml`, which holds this repository's inputs, and
  run `mise run fix:canon-files`; never edit one by hand.
- **There is no repo lint config.** clippy, rustfmt, typos, yamllint,
  rumdl and the rest are configured once in the canon's `mise/`, which
  the `include` of `mise.toml` brings at the gate's pin. A repo-local
  `clippy.toml` is refused outright by `lint:rust`. Do not reintroduce
  one.
- **There is no task runner but mise.** `mise run ci` locally is exactly
  what CI runs — same tools, same versions, same order, from the same
  lockfiles.
- **Releases are the canon's**, phase 1 (`release.yml`) and phase 2
  (`publish.yml`) both calling shared workflows. Merging the Release PR
  is the commitment point. Nothing here builds, signs or publishes.

`mise.toml` includes the belt and sets this repository's `[env]`. The
tools of one kind of work are an environment, a `mise.<env>.toml` with a
lock of its own: this repository's pins, the Rust toolchains, the build
inputs the artifact classes assert and the tools its tests start, are in
`mise.rust.toml`. Each task is a file of `mise-tasks/`, whose `#MISE`
header holds its description and names its environment.

## Commands

Set up a clone with the once-per-clone lines in the
[README](README.md#building-and-developing). A `cargo` command below runs
in this repository's toolchain as `MISE_ENV=rust mise x -- cargo …`.

- `mise run ci` — the whole gate: every org `lint:*`, this repo's
  `lint:*`, `test`, and the coverage ratchet
- `mise run test` — the test suite (`cargo nextest run --workspace
  --all-features --locked`, less each test binary that a
  `test:conformance-*` task runs), after `test:doc` and every one of those
  tasks
- `mise run test:conformance-bmpsuite` — bmpsuite, a suite of test files:
  each sound BMP is served with the suite's own picture and each broken one
  refused
- `mise run test:conformance-exif-orientation` — photographs in every EXIF
  orientation: decoded, served and turned right
- `mise run test:conformance-jxl` — the streams of the JPEG XL conformance
  suite: each is served, and decoded to the samples libvips reads, or to the
  standard's own picture where it reads none
- `mise run test:conformance-pngsuite` — PngSuite, a suite of test files:
  its sound files decoded to the samples libvips reads, its broken ones
  refused
- `mise run test:doc` — the doc tests (`cargo test --doc`, same
  arguments), which nextest does not run; a warning in one is an error
- `cargo nextest run -p iiif-core --test <name> <filter>` — one test
  file; the codecs' unit tests (`--lib codec`) run the commands a refusal
  or an advice prints, and need the mise tools (`conda:libvips`,
  `conda:openjpeg`, `conda:openjph`)
- `mise run lint:docs` — rustdoc with warnings as errors
- `mise run lint:hakari` — every outside package is built with one set of
  features, whichever member is built; red where `crates/workspace-hack`
  lacks one, which `mise run fix:hakari` writes
- `mise run fix` — every write-mode fixer (rustfmt, taplo, shfmt, rumdl,
  cargo-hakari)
- `mise run coverage:check` — the committed `.coverage-floor` ratchet
- `mise run audit:fuzz` — the sanitized fuzz run (cron; needs the dated
  nightly pinned in `mise.rust.toml`)
- `IIIF_WRITE_SURFACE=1 cargo nextest run -p iiif-server --test surface` —
  write `surface.snapshot.txt`, the record of what a release promises, from
  the code; without the variable the test compares the two. A line that is
  changed or lost is a breaking change
- `mise run test:conformance-iiif` — the official IIIF validator against
  the built server, as the gate runs it: eight tests, `iiif_3_level_0`,
  `_level_1`, `_level_2` and `_optional`, and the same four of `iiif_2`.
  They need the mise tools (`uv`, `conda:libmagic`)
- `cargo nextest run -p iiif-server --test conformance_iiif
  iiif_3_level_2` — the validator at one API version and level
- `mise run audit:iiif-validate` — the same validators against the
  published image of the current release (cron), or against
  `IMAGE=<ref>`
- `mise run audit:speed` — the cases of `speed.toml` against the last
  release's server, both built and timed here (cron); a case more than
  1.25 times as slow is red
- `mise run audit:decoders` — every tracked master, decoded here and by
  OpenJPEG, JasPer, libvips or the reference software of JPEG, which is
  the locked project in `tools/jpeg-reference/` (cron); a picture they do
  not make is red
- `mise run audit:conformance-jxl` — the JPEG XL conformance suite, decoded
  here and held to the standard's own pictures by the standard's allowance;
  it fetches them from the suite's publisher, and holds what is served of a
  fetched stream with a profile to its picture converted (cron)
- `mise run audit:conformance-webp` — the WebP project's test data, fetched
  by the list in `tests/suites/webp/`, since its project states no terms for
  it (cron); a file not decoded to what its own decoder writes is red
- `mise run audit:formats` — one picture in every output format (cron);
  one more than 4 times as slow as JPEG is red
- `mise run audit:load` — more clients than the server admits (cron);
  any answer but a 200, or a 503 with `Retry-After`, is red
- `mise run audit:scoreboard` — this server's speed beside Cantaloupe's,
  IIPImage's and libvips's (cron; needs Linux and Docker); a missing
  figure is red, a row this server loses is not
- `mise run image:check <ref>` — what the release asserts about a built
  image: it is of this tree's version, serves, stops cleanly and is under
  its size ceiling (needs Docker)
- `mise run binary:check <directory> <target>` — what the release
  asserts about a built binary: it is of this tree's version, serves and
  stops cleanly
- `mise run audit:deny` / `audit:links` — advisory feed, link liveness

Nothing is fingerprinted any more: the gate is cheap enough to run whole,
and a cache that decides what to skip is a second opinion about what
changed.

## Ground rules

- **No lint exemptions, ever — and the exception mechanism is
  `#[expect(..., reason = "...")]` and nothing else.** The org runs
  clippy at every group including `restriction`, minus the canon's named
  exclusions (counted and justified in the canon's
  `docs/tooling-verdicts.md`), with `-D warnings`. A crate-level
  `#![allow(clippy::<group>)]` is a hard error in the gate: it would
  silence every level the task sets and still exit 0. An expectation
  stands on the one item it is for: `lint:rust` refuses one on a file,
  a module or a crate, and one of a lint the canon excludes.
- **Main is protected; all changes land by PR.** No direct pushes. The PR
  title becomes the permanent squash subject and is held to the commit
  canon — conventional, imperative, lowercase, 72 columns.
- **Every commit is signed off** (`git commit -s`); `lint:dco` refuses a
  commit whose sign-off does not match its author.
- **No closing keywords next to cross-repo references** in PR/commit
  prose ("fixes owner/repo#N" auto-closes the other repo's issue on
  merge). Use descriptive wording.
- **Dependencies must survive cargo-deny**: permissive licences only,
  wildcard bans, reasoned skips for duplicate versions. The policy is the
  canon's `mise/deny-org.toml`. `deny.toml` holds only the lists that
  describe this tree, each entry with its reason, and `lint:deny` is red
  on any other key and on an entry nothing uses.
- The fuzz harness (`fuzz/`) is a member of the workspace: it inherits
  the edition and the lints, and shares the one
  `Cargo.lock` and `deny.toml`. The root `deny.toml` names
  `libfuzzer-sys` twice for it, its build script and its NCSA licence.
  `lint:fuzz-build` compiles the targets on stable in the gate;
  `audit:fuzz` runs them under AddressSanitizer on the dated nightly
  toolchain, every night (`deep-tests.yml`).
  Each target's corpus is committed under `fuzz/corpus/<target>/`:
  the nine `master_*` targets, one for each decoder of masters, link to
  the image fixtures and to every test file of the suites under
  `vendor/`, and hold `request_*` files, each a small fixture followed by
  the eight bytes that are its image request (in a `free` box in a JP2
  file). `master_jpeg2000` also holds one hostile file of `j2k`'s
  corpus, which a server test reads there, and
  `one_tile_65536x32768.j2c`, a copy of that file whose one tile is the
  whole picture. The other targets hold
  `seed-NN` files curated from the tests' own literals. A crash
  input the fuzzer finds is committed beside them as a regression seed.
  The nine share `fuzz/src/lib.rs`, a library with tests of its own,
  which passes over a file of another target's kind, and does not
  compile while a `MasterKind` has no target.
- **A new Rust or shell file carries the same two-line SPDX header every
  other one carries** — a copyright line and a licence-identifier line
  naming AGPL-3.0-only — above the `//!` docs in Rust and below the
  shebang in shell. Copy it verbatim from a neighbouring file rather
  than from here: the tags are what `reuse` parses, so a document that
  spells them out becomes a file making its own licence declaration.
  Every other file type is covered by the blanket entry in `REUSE.toml`
  and needs nothing; `lint:reuse` proves it. A fixture that is another
  project's work has its own entry there and its source in
  `tests/fixtures/PROVENANCE.md`.
- **The Dockerfile does not compile anything.** The binary is built by
  the oci-image class from the `binary-crate: crates/server`
  declaration in the publish stub, in the mise-pinned toolchain, and
  COPYed in from `dist/` (`.github#295`, `.github#775`): the org's repro
  gate measured the in-container cargo build nondeterministic while the
  same crates built bit-for-bit natively. Keep the Dockerfile pure
  assembly over digest-pinned inputs, and do not reintroduce a prepare
  script — the class refuses `prepare` and `binary-crate` together.

## Code standard

The org's code standard is `CONTRIBUTING.md` in
`monumental-archive/.github`, sections "Code standard" and
"Testing standard":
<https://github.com/monumental-archive/.github/blob/main/CONTRIBUTING.md>.
Read both before writing or reviewing code here. They are not
copied into this repository.

## Architecture

Three product crates:

- **`crates/core` (iiif-core)** — everything spec-shaped and
  pixel-shaped: URL grammar parsing/printing
  ([grammar.rs](crates/core/src/grammar.rs), property-tested for
  round-trips and canonicalization), request evaluation
  ([eval.rs](crates/core/src/eval.rs)), the decode→transform→encode
  pipeline ([pipeline.rs](crates/core/src/pipeline.rs)), codec
  integrations under `codec/`, info.json generation
  ([info.rs](crates/core/src/info.rs)), and the 2.1 compatibility layer
  ([v2.rs](crates/core/src/v2.rs)). The seam to storage is
  `Read + Seek` ([source.rs](crates/core/src/source.rs)): a decoder reads
  what it needs of a master, whatever holds it.
- **`crates/sources` (iiif-sources)** — storage backends: local
  filesystem, and S3-compatible object stores, Google Cloud Storage and
  Azure Blob Storage (a master is read by range, through one bounded
  block cache). The tests of the last two start their emulators, and
  need the mise tools (`github:fsouza/fake-gcs-server`, `npm:azurite`).
- **`crates/server` (iiif-server)** — the HTTP layer on hyper 1.x
  directly: routing/headers/conneg
  ([app.rs](crates/server/src/app.rs)), bounded decode pool with 503 +
  Retry-After backpressure, `/healthz` and Prometheus `/metrics`, and the
  CLI (`serve`, `check`, `healthcheck`).

A fourth, `crates/harness` (iiif-harness), is test tooling and never
shipped: it runs the official IIIF validators, from the locked project in
`tools/iiif-validator/`, against a running server or a container image,
the release's own checks of a built image (`image:check`) and of a built
binary (`binary:check`), and the audits of the decoders beside others, of
the output formats, of the server under load and of its speed beside
other servers (`audit:decoders`, `audit:formats`, `audit:load`,
`audit:scoreboard`). It also holds a decoder to a suite of test files
([suite.rs](crates/harness/src/suite.rs)): each suite is committed under
`vendor/<name>/`, its files held to the SHA-256 of each in its `PINNED.toml`
(`lint:vendored`), and is a test of its own
(`crates/harness/tests/conformance_<name>.rs`) that a task of its own runs
(`test:conformance-<name>`). One whose project does not say that its files
may be copied is not committed: a list under `tests/suites/<name>/` holds
them to their SHA-256, and a weekly audit fetches them
(`audit:conformance-webp`). A sound file that is refused is named in the
suite's list, with its reason, and the match is exact.
Validator tests that are broken in the validator itself are expected to
fail, by name, and the match is exact: one that starts to pass is red
until its entry is deleted.

A fifth, `crates/workspace-hack`, holds no code. Its `Cargo.toml` names
the outside packages with the features all the members ask for together,
and every member has it as a development dependency, so a member built
alone compiles no package again. cargo-hakari writes it from
`.config/hakari.toml`; never edit its generated section by hand. A package
it adds goes by hand into the list for `lint:machete` above that section.

Correctness is enforced three ways and new work should slot into them:
the official IIIF validators against the built server in the gate and the
published image on the cron, golden/differential
tests pinning pixels against libvips/libjpeg/OpenJPEG (masters
and goldens are committed under `tests/fixtures/`, and
[PROVENANCE.md](tests/fixtures/PROVENANCE.md) records how each was
made) and a weekly vote of other decoders on every tracked master, and
property tests over the grammar and over random requests
served to pixels. Correctness fixes want a failing test first.

`mise run bench` times the requests of [speed.toml](speed.toml) on
committed masters ([serve.rs](crates/core/benches/serve.rs)); no gate or
cron runs it. The cron runs the same requests over HTTP against the last
release (`audit:speed`, the org belt's). A kind of master or an output
format with no case there is a red test
([cases.rs](crates/harness/tests/cases.rs)). The
cron also times the server beside others (`audit:scoreboard`), as
[scoreboard.md](docs/bench/scoreboard.md) says; the other comparisons
under `docs/bench/` are dated records. Raw spike output is gitignored.

## What is published

Two artifact classes, by one rule: the container image, and a signed
binary for every platform the gate tests.

- `oci-image`: `ghcr.io/monumental-archive/iiif-server`, built per
  architecture on native hardware and smoke-tested before and after
  publication (`image:check`).
- `rust-binary`: an archive for each of the canon's five targets on the
  release, each built and smoke-tested on its own hardware
  (`binary:check`).

Both are signed and attested through the org signer. A platform that
joins `shards.toml` joins the release in the same change, or the change
says which issue adds it.
The workspace crates are `publish = false`.
