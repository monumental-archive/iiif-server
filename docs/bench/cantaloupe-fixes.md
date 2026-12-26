# What Cantaloupe's fixes say to test here

A reading, on 2026-12-26, of the fixes in the history of
[Cantaloupe](https://cantaloupe-project.github.io/), the image server this
project was [measured beside](cantaloupe-eval.md). They are a good list of
what to test in an image server, and each kind that carries over is held
here by a test or an issue. It compares nothing.

What was read: eight of its issues, and its
[CHANGES.md](https://github.com/cantaloupe-project/cantaloupe/blob/develop/CHANGES.md),
999 lines and 434 entries, 53 of them fixes to how an image is handled.
Most are in code this server does not have: its caches, its image tools and
its configuration.

| Kind | Where it shows | Here |
| --- | --- | --- |
| Colours shifted or cast | issues [775][c775], [591][c591] and [414][c414] | [#45] |
| An orientation tag, and cropping | 4.0.3 | [#459] |
| A source of fewer than three pixels a side | 4.0.2, 3.2.2, 4.1.1 | `awkward_shapes.rs` |
| A size that rounds to no pixels | 3.1.2 | `awkward_shapes.rs` |
| A palette corrupted by a crop | 3.4.3 | `awkward_shapes.rs` |
| Gray with alpha, scaled | pull request [958][c958] | `awkward_shapes.rs` |
| Wrong URIs for an encoded identifier | 3.4.2 | read: `id` and the canonical link are encoded |
| Cache headers on an error | 3.3.1 | read: a 400 and a 404 carry none |
| A backslash in an identifier | 4.1.5 | read: refused |
| A slow rotation | issue [436][c436] | [#471] and [#474] |

Before the test there was a probe by hand: eight masters of awkward shapes,
13 requests of each. Of 104 answers, 81 were a 200 and 23 a 400 with its
reason. [awkward_shapes.rs](../../crates/core/tests/awkward_shapes.rs) asks
the same kinds of request of every such shape, in every format, and holds
each answer.

[#45]: https://github.com/monumental-archive/iiif-server/issues/45
[#459]: https://github.com/monumental-archive/iiif-server/issues/459
[#471]: https://github.com/monumental-archive/iiif-server/issues/471
[#474]: https://github.com/monumental-archive/iiif-server/issues/474
[c414]: https://github.com/cantaloupe-project/cantaloupe/issues/414
[c436]: https://github.com/cantaloupe-project/cantaloupe/issues/436
[c591]: https://github.com/cantaloupe-project/cantaloupe/issues/591
[c775]: https://github.com/cantaloupe-project/cantaloupe/issues/775
[c958]: https://github.com/cantaloupe-project/cantaloupe/pull/958
