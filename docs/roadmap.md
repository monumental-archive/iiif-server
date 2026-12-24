# Roadmap

What this project intends to do, and not do, over the next year. The
feature surface is not on the list: it is finished by design, and the
reasoning for that is in [MAINTENANCE.md](../MAINTENANCE.md) and the
pre-refusals in [design-spec.md](design-spec.md).

This document exists so that "will you add X?" has an answer that does not
depend on catching the maintainer in a particular mood.

## Where the project is

Milestones M0 through M7 are built: the full IIIF Image API 3.0 and 2.1
level-2 compliance tables plus the entire optional feature surface,
object-store sources, HTTP caching semantics, the completionist output
sweep, and hardening. Three parts of M2 are not built: some formats of
the source-format matrix ([#328]), ICC colour management ([#45]), and the
third implementation of the differential JP2 rig ([#46]). Three parts of
M4 are not built: the source-metadata cache ([#3]), and GCS and Azure and
a test against a hosted object store (both [#391]). The official
validators gate every pull request and run again every week against the
published container image.

M8 — packaging and launch — is partly done. A signed, attested container
image publishes from a tagged release, and it is the only artifact. What
remains of M8 is naming and the launch work below.

## Will do

Each item is an issue in the
[tracker](https://github.com/monumental-archive/iiif-server/issues), which
says where it stands.

**The rest of the design.** The source formats the design lists and the
server refuses ([#328]), ICC colour management ([#45]), and a third
decoder in the JP2 comparison ([#46]). Five items are still to be decided:
what to cache or read by range from an object store ([#3]), settings from
the environment ([#382]), GCS and Azure ([#391]), more than one root
([#392]), and two pieces of `check` advice ([#393]).

**Correctness of what is served.** A master's levels stated once ([#378]),
bitonal output at an angle ([#350]), response headers and entity tags
([#372]), identifiers that name something other than a file ([#359]),
and the rounding of `w,` and `,h` ([#390]). A robustness corpus mined from
the incumbent's bug history ([#73]).

**Operating it.** Flag values the server cannot run with ([#374]), memory
taken by info.json requests ([#383]), the `check` command's walk of a
directory ([#375]), the start line in the log ([#327]), the command line's
output ([#329]), and what follows from the deprecation of the TLS crypto
provider ([#381]).

**Speed.** A weekly comparison with the last release ([#312]), whole-number
arithmetic per sample ([#310]), and deep zoom-outs on very large masters,
which is a codec-level follow-up ([#41]).

**Tests.** The mutants that survive the weekly run ([#220]), the decoder
fuzz target on the nightly run ([#342]), and the validator tests expected
to fail, each until the validator is fixed ([#351]).

**Windows support**, which needs Windows identifier-resolution path
semantics first ([#44]).

**Launch.** Positioning and a recipe for transcoding to HTJ2K ([#38]), a
public demo instance ([#48]), and a release runbook of this repository's
own beside the organisation's ([#70]).

## 1.0

Not a routine increment: it is the scope-freeze commitment in
MAINTENANCE.md, made deliberately and once. The release tooling is
configured so that reaching 1.0.0 by accident is impossible.

## Will not do

These are refused in advance, permanently, so that a refusal is a citation
rather than an argument. Each has a reason recorded in
[design-spec.md](design-spec.md) or [MAINTENANCE.md](../MAINTENANCE.md):

- **AVIF and JPEG-XL output.** Spec-legal via `extraFormats`, and exactly
  how scope-frozen projects die. Modern-format transcoding is the CDN
  layer's business.
- **Authentication or access control in the engine.** That is the reverse
  proxy's job; the forward-auth recipe is in
  [deployment.md](deployment.md). A seam exists if reality overrules, but
  the default answer is no.
- **Presentation API, manifest generation, viewers.** This is the Image
  API box only — the pixel layer. Manifests come from the application that
  owns the objects; viewers are embedded JavaScript consuming both.
- **Per-image metadata in `info.json`**, including `rights` and
  attribution. It requires per-image configuration, which breaks both
  zero-config operation and the property that every image's `info.json` is
  generated the same way.
- **Video or PDF sources, embedded scripting, derivative caches,
  in-process TLS, lossy WebP, Image API v1, and feature toggles of any
  kind.** Lossy WebP would require C libwebp, which the security property
  forbids outright.
- **crates.io publication.** Refused permanently and independently of
  naming — the library crates here divide one binary and have no other
  consumer, so there is no API to promise anything about.

Contributions in the welcome categories — correctness fixes with a failing
test, security fixes, documentation accuracy, additional golden, property
or fuzz coverage — are wanted regardless of anything on this list. See
the organisation's contributing guide
([monumental-archive/.github](https://github.com/monumental-archive/.github)).

## How this document changes

The "will not do" list is stable by construction: changing it means
changing the design spec, which is a deliberate act with its reasoning
written down. The "will do" list tracks the issue tracker and is expected
to move. If the two ever disagree, the design spec wins.

[#3]: https://github.com/monumental-archive/iiif-server/issues/3
[#38]: https://github.com/monumental-archive/iiif-server/issues/38
[#41]: https://github.com/monumental-archive/iiif-server/issues/41
[#44]: https://github.com/monumental-archive/iiif-server/issues/44
[#45]: https://github.com/monumental-archive/iiif-server/issues/45
[#46]: https://github.com/monumental-archive/iiif-server/issues/46
[#48]: https://github.com/monumental-archive/iiif-server/issues/48
[#70]: https://github.com/monumental-archive/iiif-server/issues/70
[#73]: https://github.com/monumental-archive/iiif-server/issues/73
[#220]: https://github.com/monumental-archive/iiif-server/issues/220
[#310]: https://github.com/monumental-archive/iiif-server/issues/310
[#312]: https://github.com/monumental-archive/iiif-server/issues/312
[#327]: https://github.com/monumental-archive/iiif-server/issues/327
[#328]: https://github.com/monumental-archive/iiif-server/issues/328
[#329]: https://github.com/monumental-archive/iiif-server/issues/329
[#342]: https://github.com/monumental-archive/iiif-server/issues/342
[#350]: https://github.com/monumental-archive/iiif-server/issues/350
[#351]: https://github.com/monumental-archive/iiif-server/issues/351
[#359]: https://github.com/monumental-archive/iiif-server/issues/359
[#372]: https://github.com/monumental-archive/iiif-server/issues/372
[#374]: https://github.com/monumental-archive/iiif-server/issues/374
[#375]: https://github.com/monumental-archive/iiif-server/issues/375
[#378]: https://github.com/monumental-archive/iiif-server/issues/378
[#381]: https://github.com/monumental-archive/iiif-server/issues/381
[#382]: https://github.com/monumental-archive/iiif-server/issues/382
[#383]: https://github.com/monumental-archive/iiif-server/issues/383
[#390]: https://github.com/monumental-archive/iiif-server/issues/390
[#391]: https://github.com/monumental-archive/iiif-server/issues/391
[#392]: https://github.com/monumental-archive/iiif-server/issues/392
[#393]: https://github.com/monumental-archive/iiif-server/issues/393
