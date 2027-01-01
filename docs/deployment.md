# Deployment recipes

The engine is deliberately narrow: stateless, no TLS, no auth, no
derivative cache. Each of those is one proven layer in front of it.

## Running

### Container

The official image is `ghcr.io/monumental-archive/iiif-server` — one
static binary, a certificate bundle and the licence texts, on nothing else.
No shell, no package manager, no distro. At v0.5.0 it is 7 to 9 MB to pull
and 15 to 23 MB unpacked, by architecture. The licence texts of what is
compiled into the binary come with the next release: they are 3.3 MB
unpacked, and compress to about 0.2 MB. No release is published with an
image over 28.5 MB unpacked.

```bash
docker run --rm -p 6363:6363 -v ./masters:/imageroot:ro \
    ghcr.io/monumental-archive/iiif-server
```

Behind a proxy, `info.json` names the address the proxy forwards, or the one
the server is told: see [The address in the
documents](#the-address-in-the-documents).

Compose, digest-pinned as a deployment should be. Renovate keeps the digest
current:

```yaml
services:
  images:
    image: ghcr.io/monumental-archive/iiif-server@sha256:...
    command: ["serve", "/imageroot", "--bind", "0.0.0.0:6363"]
    volumes: ["./masters:/imageroot:ro"]
    ports: ["6363:6363"]
    environment:
      IIIF_SERVER_MAX_AREA: "16777216"
      # Behind a proxy: the address clients ask the proxy for.
      # IIIF_SERVER_PUBLIC_BASE: "https://images.example.org"
    # All true of this image, and worth asserting: the server is stateless,
    # needs no writable filesystem, and drops every capability.
    read_only: true
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
```

The image declares its own `HEALTHCHECK`, which is why `iiif-server
healthcheck` exists: there is no shell in the image for a probe to use, so the
binary probes itself. Under Kubernetes use an ordinary `httpGet` probe against
`/healthz` instead — that needs nothing inside the container. A probe written by
hand sends a `Host` header, as every HTTP client and `healthcheck` itself do: an
HTTP/1.1 request without one is a 400, for `/healthz` too.

Object storage works the same way, with credentials from the environment:

```bash
docker run --rm -p 6363:6363 -e AWS_ACCESS_KEY_ID -e AWS_SECRET_ACCESS_KEY \
    ghcr.io/monumental-archive/iiif-server \
    serve s3://bucket/prefix --endpoint https://objects.example.com
```

[Object stores](#object-stores) has the address and the credentials of each
kind.

Before deploying, audit a collection with the inspector — no server, no
config:

```bash
docker run --rm -v ./masters:/imageroot:ro \
    ghcr.io/monumental-archive/iiif-server check /imageroot
```

### Verifying what you pulled

The image is signed keylessly by the organisation's signer — a repository
that runs no build code and holds the only signing identity on the
release path — so the identity you require is the signer's workflow, not
this repository's. An image's tag is the version alone, and the release's has a
`v` before it:

```bash
gh attestation verify oci://ghcr.io/monumental-archive/iiif-server:0.3.4 \
    --owner monumental-archive \
    --signer-workflow monumental-archive/signer/.github/workflows/sign.yml \
    --source-ref refs/tags/v0.3.4 \
    --deny-self-hosted-runners
```

### A binary

Each release after 0.3.4 has the server as a single binary for every platform
the tests run on, and for macOS on x64. Windows has one after 0.4.1:

| Platform | Target |
| --- | --- |
| Linux, x64 | `x86_64-unknown-linux-musl` |
| Linux, arm64 | `aarch64-unknown-linux-musl` |
| macOS, arm64 | `aarch64-apple-darwin` |
| macOS, x64 | `x86_64-apple-darwin` |
| Windows, x64 | `x86_64-pc-windows-msvc` |

Download the archive of a platform, check that the organisation's signer
attested it for that tag and that it is the release's own asset, and unpack it:

```bash
version=<version>
target=x86_64-unknown-linux-musl
archive="iiif-server-${version}-${target}.tar.gz"
gh release download "v${version}" --repo monumental-archive/iiif-server \
    --pattern "${archive}"
gh attestation verify "${archive}" \
    --owner monumental-archive \
    --signer-workflow monumental-archive/signer/.github/workflows/sign.yml \
    --source-ref "refs/tags/v${version}" \
    --deny-self-hosted-runners
gh release verify-asset "v${version}" "${archive}" \
    --repo monumental-archive/iiif-server
tar -xzf "${archive}"
```

The same on Windows, in PowerShell:

```powershell
$version = "<version>"
$target = "x86_64-pc-windows-msvc"
$archive = "iiif-server-$version-$target.tar.gz"
gh release download "v$version" --repo monumental-archive/iiif-server `
    --pattern $archive
gh attestation verify $archive `
    --owner monumental-archive `
    --signer-workflow monumental-archive/signer/.github/workflows/sign.yml `
    --source-ref "refs/tags/v$version" `
    --deny-self-hosted-runners
gh release verify-asset "v$version" $archive `
    --repo monumental-archive/iiif-server
tar -xzf $archive
```

PowerShell goes on after a command that fails, so read what each `verify`
prints before you run the program. `tar` is [part of
Windows](https://devblogs.microsoft.com/commandline/tar-and-curl-come-to-windows/)
from build 17063, so Windows Server 2016 has none: unpack the archive there
with a program that reads `.tar.gz`.

The organisation's runbook has more ways to check a release, offline and by
checksum among them: [Verifying, as a consumer
would](https://github.com/monumental-archive/.github/blob/main/docs/runbook.md#verifying-as-a-consumer-would).

On macOS, download with those commands and not with a browser. The binaries are
not notarized by Apple, and macOS may refuse to open one that a browser
downloaded, because it cannot verify the developer. If you have such a file,
run the two `verify` commands above on its archive first. Only if both pass, and
within about an hour of the refused attempt, go to System Settings, Privacy &
Security, and choose Open Anyway for that one file. Apple describes [the
warning](https://support.apple.com/en-us/102445) and [the
steps](https://support.apple.com/guide/mac-help/mh40616/mac).

On Windows too, download with those commands and not with a browser. The binary
has no Authenticode signature, and SmartScreen may stop one that a browser
downloaded, with "Windows protected your PC". If you have such a file, run the
two `verify` commands above on its archive first. Only if both pass, choose Run
anyway for that one file. Microsoft describes [the
warning](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation).

There is no installer script. To build from source instead, use the pinned
toolchain:

```bash
mise trust
MISE_ENV=rust mise install
MISE_ENV=rust mise x -- cargo build --release --locked --bin iiif-server
```

The invocations are the same either way:

```bash
iiif-server serve ./images
```

```bash
iiif-server serve s3://bucket/prefix --endpoint https://objects.example.com
```

Masters in more than one place are [several roots](#several-roots) of one
server. An object store's credentials come from the environment: see [Object
stores](#object-stores). The only other knobs:

| Flag | Variable | Default | Meaning |
| --- | --- | --- | --- |
| `--bind` | `IIIF_SERVER_BIND` | `127.0.0.1:6363` | listen address |
| `--public-base` | `IIIF_SERVER_PUBLIC_BASE` | from the request | `http://` or `https://`, a host and an optional path prefix: what `id`/`@id` and canonical links start with |
| `--max-width` | `IIIF_SERVER_MAX_WIDTH` | 8192 | published and enforced width limit, at least 1 |
| `--max-height` | `IIIF_SERVER_MAX_HEIGHT` | 8192 | published and enforced height limit, at least 1 |
| `--max-area` | `IIIF_SERVER_MAX_AREA` | 33554432 (32 MP) | published and enforced area limit, at least 1 |
| `--jpeg-quality` | `IIIF_SERVER_JPEG_QUALITY` | 85 | quality of every JPEG, the one in a PDF included: 1, the fewest bytes, to 100, the closest picture |
| `--workers` | `IIIF_SERVER_WORKERS` | CPU count | concurrent decode bound, at least 1; each has a thread |
| `--queue-depth` | `IIIF_SERVER_QUEUE_DEPTH` | 64 | admitted waiters beyond the workers; overflow → 503 + Retry-After |
| `--endpoint` | `IIIF_SERVER_ENDPOINT` | — | S3-compatible endpoint URL, for every S3 root; needs one |
| `--source-cache` | `IIIF_SERVER_SOURCE_CACHE` | 268435456 (256 MiB) | bytes of masters in object stores kept in memory, for all such roots together; 0 keeps none; needs an object-store root |
| `--cache-max-age` | `IIIF_SERVER_CACHE_MAX_AGE` | 3600 (1 hour) | seconds a cache may keep an image or an info.json before it asks again: the `max-age` of `Cache-Control`; 0 has it ask each time |
| `--drain-timeout` | `IIIF_SERVER_DRAIN_TIMEOUT` | 8 | seconds a stop waits for the requests in flight before the process ends; 0 waits for none |
| `--max-decode-pixels` | `IIIF_SERVER_MAX_DECODE_PIXELS` | 268435456 | pixels of the largest master that is served by decoding it whole, at least 1; one of more is a 403 that says how to make a pyramid of it |
| `--log-format` | `IIIF_SERVER_LOG_FORMAT` | `text` | form of the log on the standard output: `text`, or `json` for one object a line; a [Windows service](#windows) logs to the Event Log whatever it says |
| `--idle-timeout` | `IIIF_SERVER_IDLE_TIMEOUT` | 75 | seconds, at least 1, after which a connection is closed whose client sends no whole request, or takes nothing of an answer; none run while an answer is made |
| `--store-timeout` | `IIIF_SERVER_STORE_TIMEOUT` | 30 | seconds one read of a master from an object store may take, tries included, at least 1; needs an object-store root |

- `--cache-max-age`: long where masters do not change, short where they are
  replaced in place, since a cache serves the old picture until then.
- `--drain-timeout`: set it below the time the platform allows a stop, which is
  10 seconds for Docker and 30 for Kubernetes unless they are told otherwise.
  Past that time the platform kills the server, and the requests with it.
- `--max-decode-pixels`: a master of any kind but TIFF, JPEG 2000 and JPEG XL
  is decoded
  whole, and one request holds all its pixels: three bytes of memory for each in
  colour, and one in gray, before what the answer takes. That is about 800 MB in
  colour at the default, for each worker. While the colours of one are converted
  it takes twice that, and up to about five times for a PNG of 16 bits. A
  pyramidal TIFF or a JP2 is decoded by region, and is not bounded by it.
  A JPEG XL is decoded by region too, and what its decoder holds is bounded by
  three bytes for each of these pixels.
- `--idle-timeout`: set it above the idle keep-alive of the proxy in front, so
  that the proxy closes a connection first and sends no request down one the
  server has just closed.

Each flag can be set by its environment variable instead, and a flag given on
the command line holds over its variable. The image's own command gives
`--bind`, so `IIIF_SERVER_BIND` does nothing in the container unless that
command is replaced; every other variable takes effect there.

A value the server cannot run with is refused at start, by a message that
names the flag or the variable it came from.

A line of the log as `text`:

```text
2026-12-31T02:29:32.134532Z  INFO iiif_server: drained cleanly
```

The same line as `json`, for a platform that reads fields from its logs:

```json
{"timestamp":"2026-12-31T02:29:32.134532Z","level":"INFO","fields":{"message":"drained cleanly"},"target":"iiif_server"}
```

`RUST_LOG` chooses the levels in either form, `info` where it is not set.

Endpoints: `/iiif/3/…` (Image API 3.0), `/iiif/2/…` (Image API 2.1),
`/healthz`, `/metrics` (Prometheus text).

Before pointing the server at a collection, run the inspector — it prints
per-master serving advice with copy-paste fixes. It takes what `serve` takes as
a root, a path or the address of an object store:

```bash
iiif-server check ./images
```

```bash
iiif-server check s3://bucket/prefix --endpoint https://objects.example.com
```

It is `iiif-server check <root>... [--endpoint URL] [--max-decode-pixels N]
[--store-timeout SECONDS]`, its flags in any order: every root given is checked,
a file reached twice once, and the last line counts them all. The status is 0
only where nothing was rejected. A local path opens no connection. In a store it
lists and reads, and changes nothing: each object under the address is a line
that names it by the address and its key, or a line for each of its
[pages](#pages-of-a-tiff), and an address that is one object's is that object.
The credentials, the flags and their variables are `serve`'s
([Object stores](#object-stores)): give `check` the ceiling the server has, and
it rejects what the server would refuse. A store that does not answer, or
refuses the listing, is one line on the error stream and counts as rejected. So
is a folder that holds a key whose path has an empty, `.` or `..` segment, such
as `a//b`: the client then lists none of the folder, and nothing in it or below
it is inspected. Its other masters are served, and each is checked by its own
address. An argument that starts with `--` is not a path: a file of such a name
is written `./--name`.

## Several roots

One server can serve masters from several places, each under a name:

```bash
iiif-server serve maps=./maps photos=s3://bucket/prefix
```

The name is the first segment of the identifier. `sheet1.tif` in `./maps` is
the identifier `maps/sheet1.tif`, and its slash is encoded in a URI:

```text
/iiif/3/maps%2Fsheet1.tif/info.json
```

An identifier whose first segment is no root's name is a 404, as a missing
master is.

- The roots are the arguments before the first flag. They are all named, or
  there is one, whose identifiers have no name in front.
- A name is the text before the first `=`. It can be what the first segment of
  an identifier can be: not empty, neither `.` nor `..`, and with no `/`,
  backslash or control character. It is given as it is, and encoded in a URI:
  `a%b` is asked for as `a%25b`.
- A single directory whose own name holds `=` or starts with `--` is written
  with its path: `./a=b`. Where a file or directory called `a=b` exists, the
  argument `a=b` has two meanings, and the server does not start.
- Every root is opened at start, and one that does not open stops the server
  with its name.

In a container each directory is a volume of its own, and the command is
replaced whole, so it gives `--bind` too:

```bash
docker run --rm -p 6363:6363 -v ./maps:/maps:ro -v ./photos:/photos:ro \
    ghcr.io/monumental-archive/iiif-server \
    serve maps=/maps photos=/photos --bind 0.0.0.0:6363
```

## Pages of a TIFF

A TIFF can hold several pages, such as a scanned document in one file. Each is
served as a master of its own, named by its file, a slash and its number from 1:
the second page of `scan.tif` is the identifier `scan.tif/2`, and its slash is
encoded in a URI:

```text
/iiif/3/scan.tif%2F2/info.json
```

- `scan.tif` alone is its first page, and so is `scan.tif/1`.
- A page past the last is a 404, and so is a page's number on a file of one
  page.
- A file or an object that has the whole name is served before a page is looked
  for. In a bucket that holds both `scan.tif` and `scan.tif/2`, the second is
  that object.
- An info.json says nothing of the other pages. `iiif-server check` prints a
  line for each, with the name it is asked for by.

A page is an image that the file does not mark as a reduced version of another.
The reduced images after it are its levels.

## Object stores

A root that holds `://` is the address of an object store. The masters are
under its prefix, or in the whole bucket when it has none:

```bash
iiif-server serve s3://bucket/prefix --endpoint https://objects.example.com
```

```bash
iiif-server serve gs://bucket/prefix
```

```bash
iiif-server serve az://container/prefix
```

Azure's own form, `https://<account>.blob.core.windows.net/<container>/prefix`,
is read too, and names the account.

An identifier, once decoded and without its root's name where the server has
[several](#several-roots), is the object's key under the root's prefix, byte for
byte. One that names a [page](#pages-of-a-tiff) names the object before its last
slash.

Credentials come from the environment. `object_store` reads it, each kind of
store its own way:

| Root | Keys | Without keys |
| --- | --- | --- |
| `s3://` | `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` | the platform's: IMDS, IRSA |
| `gs://` | `GOOGLE_SERVICE_ACCOUNT` (the path of a key file) or `GOOGLE_SERVICE_ACCOUNT_KEY` (the key itself) | `GOOGLE_APPLICATION_CREDENTIALS`, then the platform's metadata server |
| `az://` | `AZURE_STORAGE_ACCOUNT_NAME` with `AZURE_STORAGE_ACCOUNT_KEY` | the account name with the platform's managed or workload identity |

There is one set for each kind of store. Two buckets of one account, and a
bucket beside directories, are served by one server. Two S3 providers with
different keys are not one server's: they are two servers.

`--endpoint`, or its variable, is for an S3-compatible service. It applies to
every `s3://` root, and is refused where none of the roots is one. The other
two take a custom endpoint from their own variables: `GOOGLE_BASE_URL`, and
`AZURE_STORAGE_ENDPOINT`, which needs `AZURE_ALLOW_HTTP=true` for plain HTTP.

### What is fetched, and what is held in memory

A master is read by range, in blocks of 65,536 bytes, and only where a request
needs it. A TIFF is read at its directories and at the tiles or strips a request
covers. A master of any other kind is read whole. A master is not downloaded ahead
of its turn: only a request that has a worker reads one.

The blocks read last are kept for the next request, up to `--source-cache`
bytes. Each request still asks the store whether the master changed, once, or
twice for a page by its number; one that did is read anew. A master that is
replaced while a request reads it is a 500 for that request, and the next is
answered from the new one.

A store that fails, or cannot be reached, is asked again, at most ten times and
for no longer than `--store-timeout`, 30 seconds unless told otherwise. That
bounds each look at a master, each read of one and each listing `check` makes,
from its first try to the last byte of the answer. A request whose store has not
answered by then is a 500, and the worker it held is free again; `check` counts
that master or folder as rejected and goes on.

Memory for masters in object stores is bounded by the source cache, and for each
worker one master of a kind that is read whole, held once, with one block and
one chunk of an answer as it arrives. A budget smaller than such a master never
holds it, and every request for it downloads it again.

A decode of a JPEG XL is held to what the largest master decoded whole takes:
three bytes for each pixel of `--max-decode-pixels`, 805 MB at the default. What
one needs depends on the file: more where it is lossy, of 16 bits, in other
colours than sRGB, or has channels beside its colours. A request that would take
more is refused, and smaller ones of the same master are served. `check` rejects
a master whose whole picture takes more, with what makes a pyramid of it.

## Orientation

A camera stores a picture as its sensor lies, and says in an orientation tag how
to turn it. A TIFF, a JPEG, a PNG or a WebP with such a tag is served as it is
viewed: the width, height, sizes and tiles of its info.json, the regions asked
of it and the pixels are all those of the turned picture. No copy with the
pixels turned is needed. `check` prints the size as served, and the tag's value
where it turns the picture. It advises where the tag cannot be read: such a
master is served as it is stored.

## Colour

Every image is served in sRGB. A master whose file says that its colours are
others is converted as it is decoded: by its ICC profile, by a PNG's `cICP`, or
its `gAMA` and `cHRM`, or as Adobe RGB where a JPEG's EXIF block says so. So a
master scanned to CMYK, or photographed in Display P3 or ProPhoto, needs no copy
made for the web. A file that says nothing is taken for sRGB, and so is a BMP
whose header states primaries and a gamma of its own and holds no profile.
`check` prints what it follows, by the profile's own name, and advises where a
profile cannot be read: such a master is served as if it had none.

```text
masters/scan.tif: OK — 512×384, 256px tiles, scale factors [1, 2]
  colour: Chemical proof
```

A CMYK master with no profile is served by a plain formula, which knows nothing
of the inks or the paper. Give it the profile it was made for. A PNG that the
server writes says that it is sRGB, and no other output says what it is: an image
with no profile is taken for sRGB on the web.

## HTJ2K copies of JPEG 2000 masters

A lossless JP2 in the classic coding can be copied to HTJ2K, which holds the
same pixels and decodes faster, in a larger file. `check` advises it for such a
master of more than 4,000,000 pixels. It advises the same command for a lossless
JP2 past that size, of either coding, that has a single resolution level. With
OpenJPEG and OpenJPH:

```bash
opj_decompress -i in.jp2 -o plain.ppm && ojph_compress -i plain.ppm -o out.j2c -reversible true -num_decomps 5 -tile_size "{1024,1024}"
```

For a gray master, write `plain.pgm` in both places: `ojph_compress` reads no
gray image from a `.ppm`. The quotes keep a shell from expanding the braces. The
copy has six resolution levels and 1024 px tiles.

`check` names the command only for the kinds of file whose copy the tests
compare with the master, pixel for pixel: lossless, gray or sRGB with no channel
definition box, or a codestream alone, of 1, 4, 8, 10, 12 or 16 bits to an
unsigned sample, every component sampled alike, at each point of the grid or at
every second one both ways. For a file in sYCC, or with subsampled chroma, the
copy is not exact: OpenJPEG rounds its colours another way, and many samples are
off by one. Such a master is served as it is. If it has one level, encode it
again from its source.

Measured 2026-12-25 on macOS arm64, with OpenJPEG 2.5.4 and OpenJPH 0.30.1, on a
4096×4096 lossless master in 1024 px tiles, five runs of each request:

| Request | Classic JP2 | HTJ2K copy |
| --- | --- | --- |
| a native 1024 px tile | 15 to 19 ms | 11 ms |
| `full/512,` | 7 to 8 ms | 5 ms |
| `0,0,2048,2048/512,` | 20 ms | 4 ms |
| `full/max` | 215 to 225 ms | 129 to 132 ms |
| size of the file | 4,258,719 bytes | 7,749,616 bytes |

A lossy JP2 is never advised it. What OpenJPEG decodes one to depends on how it
was built: of an 8192×8192 master, 5,279 of 201,326,592 samples differ by one
between OpenJPEG 2.5.4 for x86-64 and for arm64. With resolution levels it is
served as it is, and a lossless copy would be many times its size. With one
level, encode it again from its source.

## The address in the documents

A viewer builds the address of every tile from the `id` of `info.json`, so it
has to be the address clients use. The canonical link of an image and the
redirect from an image's base URI to its `info.json` hold it too. It starts with
`--public-base` where that is set. Otherwise the scheme and the host are read
from the request, each from the first of these that gives it:

1. `Forwarded`, its first element's `proto` and `host`;
2. `X-Forwarded-Proto` and `X-Forwarded-Host`, the first value of each;
3. `http`, and the `Host` header, or the host of the request's target where that
   is an absolute address.

A request that gives a scheme other than `http` or `https`, or something that is
no host, is a 400 that names the header. So is one that names no host at all, as
one of HTTP/1.0 may, where its answer would hold an address. `Vary` names all of
these headers, for a cache to keep one document for each address.

A deployment with a fixed public address sets `--public-base`: no request can
then move the address, and `info.json` varies with `Accept` alone. Any client
can send these headers, as it can send any `Host`. A deployment under a path
prefix has to set it, because no prefix is read from a request.

## TLS + caching: any CDN or reverse proxy

Derivatives are immutable per canonical URL and carry strong ETags, so
ordinary HTTP caching does all the work. nginx sketch:

```nginx
proxy_cache_path /var/cache/iiif keys_zone=iiif:64m max_size=20g inactive=30d;

server {
    listen 443 ssl;
    # ssl_certificate …; ssl_certificate_key …;

    location /iiif/ {
        proxy_pass http://127.0.0.1:6363;
        # The address clients ask for, which `info.json` names.
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_cache iiif;
        proxy_cache_valid 200 30d;
        proxy_cache_use_stale error timeout updating;
        proxy_cache_lock on;      # collapse concurrent misses per tile
    }
}
```

A CDN in front (any of them) works the same way: honor `Cache-Control`
and `ETag`, key on the full path. `503 + Retry-After` from the engine
means the decode pool is saturated — let it surface rather than retrying
instantly.

## Access control: forward-auth at the proxy

The engine serves whatever it is asked for; the proxy decides who asks.
nginx `auth_request` sketch:

```nginx
location /iiif/ {
    auth_request /_authz;
    proxy_pass http://127.0.0.1:6363;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-Proto $scheme;
}

location = /_authz {
    internal;
    proxy_pass http://auth-service/check;
    proxy_pass_request_body off;
    proxy_set_header X-Original-URI $request_uri;
}
```

Traefik ForwardAuth / Caddy `forward_auth` are equivalent. Per-image
policy belongs to the auth service, which sees the original URI
(identifier included). The [pages of a TIFF](#pages-of-a-tiff) have identifiers
of their own: a rule for `scan.tif` has to hold for `scan.tif%2F1` and the rest
too.

## Systemd sketch

```ini
[Service]
ExecStart=/usr/local/bin/iiif-server serve /srv/images --bind 127.0.0.1:6363 \
    --public-base https://images.example.org
Restart=on-failure
DynamicUser=yes
ProtectSystem=strict
ReadOnlyPaths=/srv/images
NoNewPrivileges=yes
```

The binary is static (musl) and needs no shared libraries, no config
file, and no writable filesystem. [Download it](#a-binary) for the host's
architecture. For an object store it reads the host's own trusted certificates.

## Windows

The server runs on Windows 10 and Windows Server 2016 or later, on x64.
[Download it](#a-binary), or build it from source.

In a console the commands are the ones above. Ctrl-C and Ctrl-Break stop
it: it takes no more requests, finishes the ones it has and ends.

Stop it that way, or with the service's stop. When the console is closed or
Windows shuts down, the server starts to finish its requests at once, but
Windows ends it at a limit of its own: about 5 seconds for a closed console,
less than the 8 the server allows itself by default. A request still running
then is cut off, and no program can extend that limit.

It is also a Windows service. In Windows PowerShell, as an administrator:

```powershell
New-EventLog -LogName Application -Source iiif-server
New-Service -Name iiif-server -StartupType Automatic `
    -BinaryPathName '"C:\iiif\iiif-server.exe" serve "D:\masters"'
Start-Service iiif-server
```

`Start-Service` returns once the server listens, and `Stop-Service` once it
has finished its requests and ended.

A service has no standard output: its log is in the Application event log,
from the source `iiif-server`. The first line registers that source, and is
needed once. The service runs without it, but Windows then shows each event
behind a note that it has no description.

- Write every path in full. A service does not start in the directory it
  was installed from.
- The flags of `serve` go in `-BinaryPathName`, after the root.
- Without `-Credential` the service runs as LocalSystem. The server needs
  only to read the masters, so give it an account that can do no more.

A name with a colon is not found on Windows, where it names a stream of a
file and not a file.

Some messages of `check` and of the server name a `vips` command. Of the
libvips builds for Windows, `web` reads no JP2, BMP, PNM or JPEG XL,
and no TIFF in ZSTD. The
message says so where its commands need the `all` build.

A message of several commands joins them with `&&`, as the one under [HTJ2K
copies](#htj2k-copies-of-jpeg-2000-masters) is. Windows PowerShell has no `&&`,
so on Windows a message has `, then:` between them: run each by itself, and the
next only if it succeeded. What only a POSIX shell runs is said there in words.
