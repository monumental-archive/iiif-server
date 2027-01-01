# Release engineering

How this repository releases, and the decisions that are ITS OWN rather
than the organisation's.

**The pipeline is not described here any more.** Since the import
(`.github#671`) this repository releases through
[monumental-archive/.github](https://github.com/monumental-archive/.github):
`docs/release.md` there is the specification, `docs/runbook.md` is the
operating manual, and this repository's `release.yml` and `publish.yml`
are stubs that call the shared workflows by pinned SHA. Anything about
phases, tags, drafts, provenance, signing or recovery is answered
there, once, for every repository — and answering it a second time here
would be a copy that can disagree with the machinery.

What follows is only what is true of *this* repository and could not be
delivered by a shared file.

## The deliverable

| Artifact | Where | Who it is for |
| --- | --- | --- |
| Container image, multi-architecture | `ghcr.io/monumental-archive/iiif-server` | deployment in containers |
| Binary, one archive a platform | the release's assets, `iiif-server-<version>-<target>.tar.gz` | a host without containers, or trying the server |

**Two artifact classes, `oci-image` and `rust-binary`, by one rule:** a
release is the container image, and a signed binary for every platform the
gate tests. An artifact class is a standing promise of evidence —
provenance, an SBOM, a signature, a reproducibility check, per release,
forever — and a platform the suite runs on is one that promise can be made
for. A platform that joins [`shards.toml`](../shards.toml) joins the release
in the same change, or the change says which issue adds it.

The binaries are the organisation's five targets: Linux on x64 and arm64,
statically linked with musl, macOS on arm64 and x64, and Windows on x64. The
gate does not run on macOS on x64. The release does: it builds and checks
every target on that target's own hardware.

The class builds cargo's default members, which `default-members` in the root
`Cargo.toml` names: the three crates of the product. The test tooling in
`crates/harness`, the fuzz harness and the generated `crates/workspace-hack`
are not among them, so an archive holds `iiif-server` alone.

`binary:check` is that class's smoke test, as `image:check` is the image's.
It asserts that `--version` prints the version this tree releases, that
`/healthz` answers, that `info.json` is a level 2 document, that a derivative
is a JPEG, and that the server ends with status 0 on SIGTERM, or on Ctrl-Break
on Windows. What it shares with `image:check` is written once, in
`crates/harness/src/released.rs`.

There is no installer script: it would be a second thing to sign, and a
download is verified with the release's own evidence
([deployment.md](deployment.md#a-binary)).

Nothing is published to crates.io. See below — a standing decision, not
a naming delay.

## Why not crates.io

Publishing `iiif-core` and `iiif-sources` is refused, permanently, and
not because of the naming question:

- Those crates exist to separate concerns inside one binary. They have
  no independent consumers, and the workspace split is an architectural
  choice, not a distribution one.
- Publishing them creates a **public Rust API with semver obligations**,
  on a project whose entire thesis is a minimal maintenance surface —
  and the compatibility promise this project actually makes covers the
  HTTP surface, the command line and its variables, the metrics, the kinds
  of master served, and the container contract, explicitly not internal
  Rust APIs.
- crates.io names are permanent and unreclaimable. A GHCR path can be
  abandoned; a crate name cannot.

Revisit only if a real consumer asks — demand, not tooling convenience.

## Why the image is `FROM scratch`

The design spec called for it, and the obstacle turned out to be
removable.

Verifying an object store's connection needs a trusted-certificate
bundle. The spec chose bundled `webpki-roots` precisely so a scratch
image could do that — but `reqwest` 0.13 removed the option entirely,
and every rustls path now resolves to `rustls-platform-verifier`, i.e.
the operating system's trust store, which a scratch image does not have.
Rather than dependency surgery, the bundle ships as a file with
`SSL_CERT_FILE` pointing at it.

Worth knowing how that failure would have presented: serving local files
works fine without it. Only object stores break.

The bundle comes from a digest-pinned `alpine` stage rather than from
the build runner's own `/etc/ssl`, because the runner image rolls
between builds and its bundle is not an input anything pins — copying it
would put an unpinned file inside a signed artifact.

The size that buys, against the incumbent's 769 MB, was at v0.5.0 9 MB
to pull and 22.8 MB unpacked on amd64, and 7 MB and 15.3 MB on arm64.
From the next release the image also holds the licence texts of what is
compiled into the binary, 3.3 MB unpacked for either architecture as
the canon's v6.0.1 gathers them, which compress to about 0.2 MB.
The unpacked size has a ceiling that is asserted rather than remembered.
The `image:check` task is the class's smoke test, which the release runs
twice: on the locally built image before anything is published, and
again on the bytes pulled back from the registry by digest. It compares
the version the image reports with the tree it runs from, which at a
release are the same, so `mise run image:check <ref>` refuses an image
of another release. It fails above 28.5 MB unpacked (`CEILING` in
`crates/harness/src/image.rs`), which is v0.5.0's amd64 image, those
texts and 2.2 MB of room, rounded up, so a release that grows by more
than the room is stopped here, as v0.4.0 was. It measures with `docker
export`, because `docker image inspect .Size` means the unpacked total
under one image store and the compressed total under the other. The
ceiling is meant to be raised when growth is real; the gate exists so
raising it is a decision recorded in a diff, alongside the figures in
README.md and docs/deployment.md, rather than a claim that quietly
stopped being true.

## Why nothing is compiled inside the Dockerfile

The organisation's reproducibility gate measured the in-container cargo
build nondeterministic while the same crates built bit-for-bit under a
pinned native toolchain (`.github#295`). So the binary is built outside,
natively per architecture, in the toolchain `mise.rust.toml` pins, and the
Dockerfile only assembles pinned inputs. One toolchain, not two;
determinism by construction rather than by audit.

**It is declared, not scripted** (`.github#775`). `binary-crate:
crates/server` in the publish stub is this repository's whole statement;
the class builds that crate through the same definition the rust-binary
class compiles with and installs the result at `dist/iiif-server`. The
prepare script this replaced was twenty-five lines that release-lab had
also written with one binary name changed — and, more to the point, it
emitted no inventory plan, so v0.2.0 hit the publish guard and never
released (`.github#773`). A declaration cannot be forgotten the way a
per-repository copy of a compile can drift.

The build revision the binary reports through `--version` and the
`iiif_build_info` metric is read at compile time by `option_env!`, from
`GITHUB_SHA` — the full forty-hex commit, which every Actions step
carries and which is identical on both legs of the reproducibility gate.
It used to come from `IIIF_BUILD_REVISION`, which the deleted prepare
script exported; a declaration cannot carry a repository's own
compile-time variable, and the platform already names this one.

## Why `cargo auditable` is not optional

Rust discards dependency information at compile time. A scanner pointed
at a stripped static Rust binary sees **one file and zero packages** —
which is exactly the zero-crates result monumental-archive hit when
scanning an image built from this repository's source.

`cargo auditable` embeds a compressed dependency list that syft, trivy
and grype all read. Verified rather than assumed: trivy identifies the
binary as `rustbinary`, and the SBOM lists 190 packages.

Two consequences:

- The build **must not strip** the binary. `strip` discards the
  non-allocated section the data lives in, silently undoing the SBOM.
  The class sets `CARGO_PROFILE_RELEASE_STRIP: "false"` for exactly
  this.
- The image SBOM the release attaches is only meaningful because of
  this. Without it the SBOM would be durable, digest-attached and
  completely useless, while *looking* like diligence.

## When one of this repository's checks is red

Eight checks here belong to this repository and not to the shared pipeline.
Two stop a release, and six run every Monday on what is already on `main` or
published.

| Check | Where it runs | A red one stops a release |
| --- | --- | --- |
| [`image:check`](#the-image-imagecheck) | in the publish run, on each architecture's image before anything is published, and on the bytes pulled back from the registry | yes |
| [`binary:check`](#a-binary-binarycheck) | in the publish run, on each target's own hardware, before anything is published | yes |
| [`audit:iiif-validate`](#the-weekly-validators-auditiiif-validate) | the weekly `own-audits` run, on the published image | no |
| [`audit:formats`](#the-output-formats-auditformats) | the weekly `own-audits` run, on the server built from `main` | no |
| [`audit:load`](#the-server-under-load-auditload) | the weekly `own-audits` run, on the server built from `main` | no |
| [`audit:conformance-bmpsuite`](#the-file-of-bmpsuite-that-is-not-committed-auditconformance-bmpsuite) | the weekly `own-audits` run, on the decoders built from `main` | no |
| [`audit:conformance-jxl`](#the-jpeg-xl-standards-own-pictures-auditconformance-jxl) | the weekly `own-audits` run, on the decoder built from `main` | no |
| [`audit:conformance-webp`](#the-webp-projects-test-data-auditconformance-webp) | the weekly `own-audits` run, on the decoder built from `main` | no |

`audit:speed`, the nightly comparison with the last release, is not one of them:
it is the organisation's, it times the requests of [`speed.toml`](../speed.toml),
and it stops no release. The organisation's [testing
standard](https://github.com/monumental-archive/.github/blob/main/CONTRIBUTING.md#testing-standard)
says what a red one means.

What happens next is the organisation's, in [When something goes
wrong](https://github.com/monumental-archive/.github/blob/main/docs/runbook.md#when-something-goes-wrong)
of its runbook. The sections below name the case of it that applies. The
choice is always the same one:

- **The cause is in the tree:** fix it on `main` and release the next version.
  A dispatch builds the tree at the tag, so it cannot pick the fix up.
- **The cause is not in the tree** (a runner, the registry, the network):
  dispatch the publish workflow again on the tag.

### What both smoke tests assert

`image:check` and `binary:check` stop at the first of these that does not
hold. The parts in angle brackets vary.

| It prints | It means |
| --- | --- |
| `--version printed "<what it printed>", expected iiif-server <version>` | the server was not built from this tree |
| `<url>: curl ended with exit status: <code>: <curl's words>` | the server started and did not answer that request, or answered it with an error status; for `/healthz`, it serves nothing. Code 28 is no answer within 30 seconds |
| `info.json is not JSON: <why>: <the answer>` | `info.json` is broken |
| `info.json: <field> is <value>, expected <value>: <the answer>` | the server does not claim level 2, or read the master's size wrongly |
| `info.json has no <field>, expected <value>: <the answer>` | the same, with the field left out |
| `derivative: <status>:<type>:<bytes>, expected 200:image/jpeg: and more than 1000 bytes` | the decode or the encode of a real master failed |

Every row but the second is a fault of the tree. So is the second, unless
`curl`'s words name the runner's network.

### The image: `image:check`

It asserts what is above, and:

| It prints | It means |
| --- | --- |
| `not healthy after <limit> s: <the last answer>` | with `starting` or `unhealthy`, the server answers and the image's own `HEALTHCHECK` does not pass; with anything else, the server never came up, and its log follows |
| `docker stop: the container exited <code> (137 means it was killed, not stopped)` | the server did not end by itself on SIGTERM, so requests in flight were cut off |
| `size: <bytes> bytes uncompressed, over the ceiling of 28500000. …` | the image grew past what the README claims |
| `the exported filesystem is empty` | Docker exported nothing: the runner, not the image |
| `docker ended with exit status: <code>: <Docker's words>` | Docker itself refused a command; its words say whether the image or the runner is at fault |

What to do:

- **Before anything is published**, a fault of the tree is the runbook's "A
  cell of a matrix class failed": the version is spent, and the next one
  carries the fix. Any other cause is its "Publish run failed before anything
  published": dispatch again on the tag.
- **On the bytes pulled back**, the same bytes had passed once, so look at the
  registry and the runner first. That is the runbook's "Half-published":
  dispatch again on the tag. A cause in the tree is still fixed on `main` and
  released as the next version. The image is neither signed nor tagged yet, so
  nobody was given it.
- **Over the ceiling**, `docker history` on a local build shows which layer
  grew. Growth nobody meant is a fault of the tree. Growth that is real is
  answered by raising `CEILING` in `crates/harness/src/image.rs`, in a reviewed
  change that also updates the figures in `README.md`, `docs/deployment.md` and
  wherever else its comment names. That is what the ceiling is for. Either way
  the next version carries it.

### A binary: `binary:check`

It asserts what is above, and:

| It prints | It means |
| --- | --- |
| `<program>: ended before it was listening: <its log>` | the server did not start; its log says why |
| `<program>: not listening after <limit> s: <its log>` | the server started and never said where it listens |
| `SIGTERM: the server ended with <status>, expected exit status: 0` | the server did not end cleanly; `signal: 15 (SIGTERM)` is a server that does not handle the signal |
| `not stopped after <limit> s: SIGTERM did not end it` | the server took the signal and still runs |

On Windows the last two say `Ctrl-Break` where these say `SIGTERM`.

What to do: repeat it on a machine of the red target, with `mise run
binary:check <directory> <target>`. The first target to fail stops the others,
so one red target does not say that the rest would pass. A fault that repeats is
in the tree, and is the runbook's "A cell of a matrix class failed": fix it on
`main` and release the next version. One that does not was the runner's, and is
"Publish run failed before anything published": dispatch again on the tag. No
binary was signed or published in either case.

### The weekly validators: `audit:iiif-validate`

The official validators run against the published image of the current
release. Each line that makes it red starts with the version of the API:

| It prints | It means |
| --- | --- |
| `<test> failed` | a validator test that should pass did not |
| `<test> did not fail: delete its entry from the expected failures (it was there because <reason>)` | a test that is broken in the validator now passes |
| `the validator did not finish:` and its log | the validator stopped early: a tool, not the image |

To tell a fault in the published image from one in the audit's own tools, look
at the same validators in the gate, which run on the server built from the tree
(`test:conformance-iiif-3-optional` and `test:conformance-iiif-2-optional`, of
`crates/server/tests/conformance.rs`), from the same locked project:

- **They pass in the gate, and a test failed here:** the fault is in the
  published image. Either `main` has fixed it since the release, or the request
  is one the gate does not make: the audit draws its sizes, regions and
  rotations at random, and the gate's are fixed. The log holds the URL. Ask a
  server built from `main` for it, and fix that server if it answers wrongly too.
- **They fail in the gate as well**, or the validator did not finish: the fault
  is in the tools or in the tree, and the published image is not shown to be
  wrong. Fix it on `main`.
- **A test did not fail:** delete its entry in
  `crates/harness/src/validator.rs`, as the message says.

A published release cannot be changed, so a fault in the image is fixed on
`main` and released as the next version: the rules at the top of the runbook's
section. There is nothing to dispatch. The audit stays red until that release.

### The output formats: `audit:formats`

It asks a server built from `main` for one picture, at the largest size the
default limits allow, in every output format. It stops no release.

| It prints | It means |
| --- | --- |
| `<format>: <time> ms, <number> times JPEG, more than 4` | that format's encoder is far slower than JPEG's |
| `<url>: <answer>, expected 200 and a time` | the server did not answer with a picture: a fault, and not one of speed |
| `<url>: no list of formats: <the answer>` | the 2.1 `info.json` does not name the formats, so nothing was compared |

A slow format asks for its encoder to be looked at. `mise run audit:formats`
repeats the comparison, and since every time is taken on one server in one run,
a slow machine alone does not make it red. If the format became slow since the
last release, `audit:speed` is red on it too, and the change is among the
commits since. If it was always slow, only this audit says so. A request that is
not answered is reproduced by asking for the URL it names.

### The server under load: `audit:load`

It asks a server built from `main` for more than it can answer, first with 64
clients and then with twice as many as its pool admits. It stops no release, and
the figures it prints are held to nothing.

| It prints | It means |
| --- | --- |
| `<number> clients: <count> answered <answer>, expected 200, or 503 with Retry-After` | under load the server gave an answer it never should: `503 without Retry-After` does not say when to come back, `000` is a request that had no answer, or none within 30 seconds, and any other is a request that failed |
| `the server ended under load` | the server crashed or was killed, for want of memory among other causes |
| `curl ended with exit status: <code>: <curl's words>` | a client's last request had no answer, or none within 30 seconds, and the server was still running |

The first two are faults of the server, and are what a deployment would meet on
a busy day. `mise run audit:load` repeats it. The third can also be the
runner: run the `own-audits` workflow again, and take it for the server's if it
comes back.

### The WebP project's test data: `audit:conformance-webp`

It fetches the 131 files that the WebP project tries its own decoder with, by the
list in [`tests/suites/webp/suite.toml`](../tests/suites/webp/suite.toml), and
decodes each. It stops no release.

| It prints | It means |
| --- | --- |
| `<file>: its samples are not those that dwebp writes as <ppm or pam>` | the file is decoded wrongly: the project's own decoder makes another picture of it |
| `<file>: the suite calls it sound, and it is refused: <words>` | the file is not served, and should be |
| `<file>: the pixel at <place> is <words>` | it is decoded rightly, and what is served of it is not what libvips makes |
| `<file>: it is served, and its judge refuses it: <words>` | libvips does not read it, so nothing judged what is served |

The first three are faults of the server, and most likely came with a new
version of the crate that decodes WebP. `mise run audit:conformance-webp`
repeats them. A line that says that a file could not be fetched, or is not the
one that the list has, means that nothing was decoded: the first can be
GitHub's, so run the `own-audits` workflow again.

### The file of bmpsuite that is not committed: `audit:conformance-bmpsuite`

The gate holds the BMP decoder to the files of bmpsuite in `vendor/bmpsuite/`.
One file, `q/rgb24prof2.bmp`, embeds a profile whose terms do not allow a copy,
so this audit fetches the suite's archive and holds the file there. It stops no
release.

| It prints | It means |
| --- | --- |
| `q/rgb24prof2.bmp: <what is wrong>` | the file is refused, or its picture is not the suite's: a fault of the server |
| `<address>: curl ended with exit status: <code>: <curl's words>` | the suite's publisher did not answer |
| `<address>: its SHA-256 is <hash>, expected <hash>` | the archive at that address is another one |

`mise run audit:conformance-bmpsuite` repeats it. For the second line, run the
`own-audits` workflow again. For the third, read what the publisher changed
before the hash is moved, in `crates/harness/src/bmpsuite.rs` and in
`vendor/bmpsuite/PINNED.toml`.

### The JPEG XL standard's own pictures: `audit:conformance-jxl`

It decodes the 40 cases of the conformance suite of ISO/IEC 18181-3 and holds each
to the standard's own picture, by what the case's `test.json` allows. It fetches
the pictures, and the four streams that are not in `vendor/jxl-conformance/`. It
stops no release.

| It prints | It means |
| --- | --- |
| `<case>: rms <figure> of <figure>, peak <figure> of <figure>: further than the standard allows` | the case is decoded wrongly |
| `<case>: not decoded here: <words>` | the case is refused, and should be served |
| `<case>: … it is within: delete its entry from the expected ones` | a library's fault is gone: delete the entry in `crates/harness/src/jxl_reference.rs` and its row of [#423](https://github.com/monumental-archive/iiif-server/issues/423) |
| `<case>/input.jxl: sample <number> is <figure> here, <figure> vips, …` | one of the four fetched streams is not decoded to what libvips reads |
| `<address>: curl ended with exit status: <code>: <curl's words>` | the suite's publisher, or GitHub, did not answer |

The first, the second and the fourth are faults of the server, and most likely came
with a new version of `jxl-oxide`. `mise run audit:conformance-jxl` repeats them.
For the last, run the `own-audits` workflow again.

For these five audits the cause, where it is in the tree, is fixed on `main` and
released as the next version, and there is nothing to dispatch: they judge
`main`, and not a release. Where `cargo ended with exit status: <code>` is all
that one of the first two prints, the server was not built, and nothing was
measured.

### The owner's step

One thing in a release nobody else can do. After the **first** publish of a
container package, GitHub keeps it private, and nobody outside the organisation
can pull it. On the organisation's page: **Packages**, the package, **Package
settings**, then under **Danger Zone** **Change visibility**, **Public**. It is
done for `iiif-server` and is not repeated for later versions. The binaries need
no such step: they are assets of the release.

## History

The pre-import pipeline, the four failed release attempts that shaped
it, the audit-derived egress allowlists and the v0.1.0 post-mortem are
recorded in this repository's git history and in the issues they cite.
They are not repeated here, because none of that machinery exists any
more: the lessons that generalised are written into the organisation's
release canon, which is where a future change to them belongs.
