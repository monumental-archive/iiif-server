# The weekly scoreboard

Every Monday the [own-audits][runs] workflow times this server beside
the other IIIF image servers anyone can run, and beside libvips, the
engine under several more. The tables are in the summary of each run.
They are not copied here: the runs are the record.

[runs]: https://github.com/monumental-archive/iiif-server/actions/workflows/own-audits.yml

A row this server loses is shown like any other, and fails nothing. The
run is red only where a table has a hole in it: a server that cannot be
built, pulled or started, a row with no figure, or a row this server
answers with an error.

## Run it

On Linux, with Docker, git and [mise](https://mise.jdx.dev), from a
clone set up as the
[README](../../README.md#building-and-developing) says:

```bash
mise run audit:scoreboard
```

It needs a few gigabytes of disk and of memory, and an otherwise idle
machine. It runs on Linux only, where a container shares the machine's
own kernel: elsewhere the servers in containers would be timed through a
virtual machine, and this one would not.

## What is timed

| column | what it is |
| --- | --- |
| iiif-server | the release binary built from the tree, with its defaults |
| Cantaloupe, cache off | its `develop` branch at a pinned commit, with OpenJPEG; it publishes no image, so [its recipe](../../tools/bench/cantaloupe/Dockerfile) is here, and [its configuration](../../tools/bench/cantaloupe/eval-cache-off.properties) |
| Cantaloupe, cache on | the same, with its [derivative cache](../../tools/bench/cantaloupe/eval-cache-on.properties) on disk, so that a warm request is a cache hit |
| IIPImage | the image it publishes, at a pinned digest, with its log off |
| libvips | its command line, no server: the time of a command, less the median time `vips --version` takes |

The versions stand above the tables of each run. Each server has the
strongest configuration that an ordinary deployment can reproduce, and
that configuration is in this repository: the two files above, and the
container options in
[scoreboard.rs](../../crates/harness/src/scoreboard.rs). A pull request
that makes one of them stronger is welcome.

Only what anyone can pull, or build from public source, is run. A
decoder or a server under an evaluation or a commercial licence is not.

## The masters

They are drawn and encoded when the run starts, and are the twelve files
of the [July 2026 record](cantaloupe-eval.md#corpus): one picture of
smooth waves, at 6500×4300, 6144×4096 and 15000×11000 pixels, as
pyramidal TIFF, JPEG, JPEG 2000 and High-Throughput JPEG 2000 (HTJ2K).
libvips, OpenJPEG and OpenJPH write them, at the versions
[mise.rust.toml](../../mise.rust.toml) pins. Real scans hold more detail, and take
every server longer.

## The requests

Each is made on every master, by one client, through the IIIF Image API
3.0. A time is `curl`'s, from the start of the connection to the last
byte.

| row | request | libvips |
| --- | --- | --- |
| native tile | `2048,2048,512,512/max/0/default.jpg` | `vips crop` |
| reduced tile | `2048,2048,2048,2048/512,/0/default.jpg` | `vips crop`, on the level at a quarter of the size |
| whole to 512 wide | `full/512,/0/default.jpg` | `vips thumbnail` |
| info.json | `info.json` | none |

- **Warm:** one server answers the request once, which is not counted,
  and then 30 times.
- **Cold:** the server is started afresh 30 times, and each time it is
  asked for every row once, in the order of the table. A later row
  finds a server that has answered the earlier ones, which helps a
  server that gets faster as it runs. The machine's own file cache is
  not emptied.
- A command of libvips starts afresh each time, so its figures are the
  same in both tables.

## Reading a table

`12.40 / 15.10, 2.00x` is a median of 12.40 ms, a slowest 1% of 15.10 ms,
and a median twice this server's. Under 1.00x is faster than this
server. Of 30 requests, the slowest 1% is the slowest one.

A server that does not serve a request shows what it answers instead: a
status such as `501`, or `200 text/html` where a page came back and not a
picture. `no figure` is a hole, and the run's log says why.

The figures are those of the machine that run was given, which its
summary names. Compare the columns of one run, not one run with
another. The servers also differ in what they send: each encodes a JPEG
at its own default quality.
