# Roadmap

What this project intends to do, and not do, over the next year. More of
IIIF is not on the list: that scope is fixed, as `MAINTENANCE.md` says under
[What is fixed, and what is not](../MAINTENANCE.md#what-is-fixed-and-what-is-not).
The kinds of master the server reads are on it.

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
image and a signed binary for each platform publish from a tagged release. What
remains of M8 is naming and the launch work below.

## Will do

Each item is an issue in the
[tracker](https://github.com/monumental-archive/iiif-server/issues), which
says where it stands. None has a date.

### Reading from object stores

- Test every week against hosted object stores ([#424])

### What a master's file says about it

- Convert every master to sRGB by the colour its file states ([#45])
- Serve a master the way up its orientation tag says ([#459])

### More kinds of master

- TIFF that is untiled, 1-bit, with alpha or in WebP tiles ([#461])
- TIFF of several pages ([#462])
- GIF, WebP, BMP and PNM ([#463])
- JPEG XL ([#464])

### Outputs and speed

- Check the speed of every kind of master and output ([#474])
- Publish a weekly comparison with other image servers ([#475])

### Testing

- Clear the mutants that survive the weekly run ([#220])
- Drop each expected validator failure once its test is fixed ([#351])

### What depends on other projects

- Choose which limits of our dependencies to take upstream ([#460])
- Remove the workarounds for decoder faults as each is fixed ([#423])
- Choose a TLS crypto provider to replace the deprecated one ([#381])

### Launch

- Run a public demo instance ([#48])

## 1.0

Not a routine increment: it is the commitment to the fixed scope in
MAINTENANCE.md, made deliberately and once. The release tooling is
configured so that reaching 1.0.0 by accident is impossible.

## Will not do

What is refused in advance, each by name, is the first list of
[What is fixed, and what is not](../MAINTENANCE.md#what-is-fixed-and-what-is-not),
so that a refusal is a citation rather than an argument. Two more things
are refused:

- **Masters that only a C library can decode.** No C parses a master, which
  is why AVIF and HEIC masters are not served.
- **crates.io publication.** Refused permanently and independently of
  naming — the library crates here divide one binary and have no other
  consumer, so there is no API to promise anything about.

Correctness fixes with a failing test, security fixes, documentation
accuracy, and more golden, property or fuzz coverage are wanted regardless
of anything on this list. Anything else that the fixed list does not refuse
starts as an issue. See the organisation's contributing guide
([monumental-archive/.github](https://github.com/monumental-archive/.github)).

## How this document changes

What is refused changes in `MAINTENANCE.md`, by a decision the owner makes
in an issue of its own. The "will do" list tracks the issue tracker and is
expected to move. If this document and `MAINTENANCE.md` ever disagree,
`MAINTENANCE.md` wins.

[#45]: https://github.com/monumental-archive/iiif-server/issues/45
[#48]: https://github.com/monumental-archive/iiif-server/issues/48
[#220]: https://github.com/monumental-archive/iiif-server/issues/220
[#351]: https://github.com/monumental-archive/iiif-server/issues/351
[#381]: https://github.com/monumental-archive/iiif-server/issues/381
[#423]: https://github.com/monumental-archive/iiif-server/issues/423
[#424]: https://github.com/monumental-archive/iiif-server/issues/424
[#459]: https://github.com/monumental-archive/iiif-server/issues/459
[#460]: https://github.com/monumental-archive/iiif-server/issues/460
[#461]: https://github.com/monumental-archive/iiif-server/issues/461
[#462]: https://github.com/monumental-archive/iiif-server/issues/462
[#463]: https://github.com/monumental-archive/iiif-server/issues/463
[#464]: https://github.com/monumental-archive/iiif-server/issues/464
[#474]: https://github.com/monumental-archive/iiif-server/issues/474
[#475]: https://github.com/monumental-archive/iiif-server/issues/475
