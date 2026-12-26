# Roadmap

What this project intends to do, and not do, over the next year. New
features of the Image API are not on the list: that surface is finished by
design, and the reasoning for that is in
[MAINTENANCE.md](../MAINTENANCE.md) and the pre-refusals in
[design-spec.md](design-spec.md). The kinds of master the server reads are
on it.

This document exists so that "will you add X?" has an answer that does not
depend on catching the maintainer in a particular mood.

## Where the project is

Milestones M0 through M7 are built: the full IIIF Image API 3.0 and 2.1
level-2 compliance tables plus the entire optional feature surface,
object-store sources, HTTP caching semantics, the completionist output
sweep, and hardening. What is not built is under [Will do](#will-do). The
official validators gate every pull request and run again every week
against the published container image.

M8 — packaging and launch — is partly done. A signed, attested container
image publishes from a tagged release, and it is the only artifact today.
What remains of M8 is naming, and the binaries and launch work below.

## Will do

Each item is an issue in the
[tracker](https://github.com/monumental-archive/iiif-server/issues), which
says where it stands. None has a date.

### Reading from object stores

- Read a master by range, through a bounded cache ([#3])
- Serve a master whose name has letters outside ASCII ([#443])
- Let `check` inspect a bucket ([#473])
- Test every week against hosted object stores ([#424])

### What a master's file says about it

- Convert every master to sRGB by the colour its file states ([#45])
- Serve a master the way up its orientation tag says ([#459])

### More kinds of master

- TIFF that is untiled, 1-bit, with alpha or in WebP tiles ([#461])
- TIFF of several pages ([#462])
- GIF, WebP, BMP and PNM ([#463])
- JPEG XL ([#464])

### Windows and binaries

- Build, run and test the server on Windows ([#44])
- Publish a signed binary for every platform the gate tests ([#467])
- Publish one for Windows ([#468])

### Answers the spec's way

- Give three answers in the form the spec gives ([#472])
- Name the right address in `info.json` behind a proxy ([#478])

### Outputs and speed

- Make every output within the published limits succeed, and sooner ([#471])
- Check the speed of every kind of master and output ([#474])
- Publish a weekly comparison with other image servers ([#475])

### Testing

- Compare every decoder with references, on the fuzz corpus too ([#46])
- Refuse a JP2 that the reference decoders refuse ([#469])
- Search at random between the URL and the pixels ([#470])
- Hold the answers for masters of awkward shapes ([#73])
- Clear the mutants that survive the weekly run ([#220])
- Drop each expected validator failure once its test is fixed ([#351])

### The command line

- Refuse the arguments a command now drops in silence ([#452])

### Operating a release

- Say what to do when one of our own checks stops a release ([#70])

### What depends on other projects

- Choose which limits of our dependencies to take upstream ([#460])
- Remove the workarounds for decoder faults as each is fixed ([#423])
- Choose a TLS crypto provider to replace the deprecated one ([#381])

### Launch

- Run a public demo instance ([#48])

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
- **Masters that only a C library can decode.** No C parses a master, which
  is why AVIF and HEIC masters are not served.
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
[#44]: https://github.com/monumental-archive/iiif-server/issues/44
[#45]: https://github.com/monumental-archive/iiif-server/issues/45
[#46]: https://github.com/monumental-archive/iiif-server/issues/46
[#48]: https://github.com/monumental-archive/iiif-server/issues/48
[#70]: https://github.com/monumental-archive/iiif-server/issues/70
[#73]: https://github.com/monumental-archive/iiif-server/issues/73
[#220]: https://github.com/monumental-archive/iiif-server/issues/220
[#351]: https://github.com/monumental-archive/iiif-server/issues/351
[#381]: https://github.com/monumental-archive/iiif-server/issues/381
[#423]: https://github.com/monumental-archive/iiif-server/issues/423
[#424]: https://github.com/monumental-archive/iiif-server/issues/424
[#443]: https://github.com/monumental-archive/iiif-server/issues/443
[#452]: https://github.com/monumental-archive/iiif-server/issues/452
[#459]: https://github.com/monumental-archive/iiif-server/issues/459
[#460]: https://github.com/monumental-archive/iiif-server/issues/460
[#461]: https://github.com/monumental-archive/iiif-server/issues/461
[#462]: https://github.com/monumental-archive/iiif-server/issues/462
[#463]: https://github.com/monumental-archive/iiif-server/issues/463
[#464]: https://github.com/monumental-archive/iiif-server/issues/464
[#467]: https://github.com/monumental-archive/iiif-server/issues/467
[#468]: https://github.com/monumental-archive/iiif-server/issues/468
[#469]: https://github.com/monumental-archive/iiif-server/issues/469
[#470]: https://github.com/monumental-archive/iiif-server/issues/470
[#471]: https://github.com/monumental-archive/iiif-server/issues/471
[#472]: https://github.com/monumental-archive/iiif-server/issues/472
[#473]: https://github.com/monumental-archive/iiif-server/issues/473
[#474]: https://github.com/monumental-archive/iiif-server/issues/474
[#475]: https://github.com/monumental-archive/iiif-server/issues/475
[#478]: https://github.com/monumental-archive/iiif-server/issues/478
