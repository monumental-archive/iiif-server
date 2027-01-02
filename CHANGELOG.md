# Changelog

All notable changes to this project are recorded here.

<!-- rumdl-disable MD013 -->
<!-- entries are commit subjects, verbatim: a recorded subject's
length is a fact about history, not prose to reflow -->

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and versions follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html)
over the surface named in [MAINTENANCE.md](MAINTENANCE.md) — the HTTP API, the
CLI flags and their variables, and the container contract. Internal Rust APIs
are not covered: nothing in this workspace is published to a registry.

## [0.6.0](https://github.com/monumental-archive/iiif-server/compare/v0.5.0...v0.6.0) - 2027-01-02

### Breaking

- **core:** The pixels of a master that states a colour other than sRGB change, and a CMYK TIFF and a JP2 with a colour profile are served where they were refused. ([#632](https://github.com/monumental-archive/iiif-server/pull/632))
- **core:** a master that states an orientation other than 1 is served turned, and its info.json gives the viewed width and height. Regions worked out on the stored picture address other pixels. ([#633](https://github.com/monumental-archive/iiif-server/pull/633))

### Added

- **core:** a JPEG master in arithmetic coding, sequential or progressive, is served like any other JPEG, and so is a TIFF with such tiles. Before, the JPEG was refused with "a JPEG that is not read", and the TIFF opened and answered image requests with an error. A lossless JPEG in arithmetic coding is still refused, and is now told to be exported again from its source. A TIFF whose JPEG tiles are of that kind, of more than 8 bits a sample or hierarchical opens and passes `check`, and a request that needs such a tile is an error. On Windows the message that prints a command for a JPEG in arithmetic coding, or for a TIFF of JPEG tiles, says to save the file again without that coding first, for libvips's builds there do not read it. ([#619](https://github.com/monumental-archive/iiif-server/pull/619))
- **core:** A master that says what its colours are is converted to sRGB. A Display P3 TIFF was up to 117 of 255 from its right colours, and is within 2. A CMYK JPEG with a profile was up to 94 from what libvips makes of it, and is within 6. A CMYK TIFF and a JP2 with a colour profile are served, where they were refused. `check` prints the profile it follows, and advises where one cannot be read. A PNG the server writes says that it is sRGB. ([#632](https://github.com/monumental-archive/iiif-server/pull/632))
- **core:** a TIFF, JPEG or PNG whose orientation tag says it is stored turned or mirrored is served as it is viewed. For a 1024x768 JPEG with an orientation of 6, info.json gave a width of 1024 and a height of 768, and the picture lay on its side. It now gives 768 and 1024, and the picture is upright. `iiif-server check` prints the size as served and the orientation. ([#633](https://github.com/monumental-archive/iiif-server/pull/633))
- **core:** A TIFF that is untiled, of 1-bit samples (CCITT Group 4 among them), with alpha, or in WebP tiles is served, where `check` said REJECTED. Some TIFFs are now refused with a command that makes a servable copy, where they were served with wrong pixels or failed on every request: one that states `FillOrder` 2 and is not in JPEG, one that states a predictor in a compression that has none, one in JPEG with tiles over 16,384 pixels on a side, and one whose alpha is not the first sample after its colour, or not the only one, which was served with that alpha dropped. A tile whose JPEG is not of the tile's own size is an error and no longer a sheared picture. ([#636](https://github.com/monumental-archive/iiif-server/pull/636))
- **core:** GIF, WebP, BMP and binary PGM and PPM files are served as masters, where they were refused as an unrecognized format. A JPEG with a side over 16,384 pixels is served, where it was refused as corrupt. ([#637](https://github.com/monumental-archive/iiif-server/pull/637))
- **core:** JPEG XL masters are served, lossy and lossless, converted to sRGB by their profile or colour encoding. Before, one was refused as an unrecognised format. The memory a decode of one takes is held to three bytes for each pixel of `--max-decode-pixels`; a request that would take more is refused with the way to make a pyramid of it. ([#638](https://github.com/monumental-archive/iiif-server/pull/638))
- **core:** A TIFF of several pages is served, each page as an image of its own. The second page of `scan.tif` is `scan.tif/2`, with the slash encoded in the URI: `/iiif/3/scan.tif%2F2/info.json`. The file's own name is its first page. Before, such a file was refused. `iiif-server check` prints a line for each page. ([#631](https://github.com/monumental-archive/iiif-server/pull/631))
- **core:** A lossless JPEG in arithmetic coding is served, where it was refused as unsupported. A JPEG of 12 bits a sample, or a hierarchical one, is refused by name and is to be exported again from its source, where the first was told a command that no test had run. ([#655](https://github.com/monumental-archive/iiif-server/pull/655))
- **core:** A JPEG XL in CMYK is served, converted to sRGB by the profile in it. Before, every image request for it was an error. ([#708](https://github.com/monumental-archive/iiif-server/pull/708))
- **server:** `serve` takes three new settings, each with a variable and the value it had as its default: `--cache-max-age` (3600 seconds), `--drain-timeout` (8 seconds) and `--max-decode-pixels` (268435456), which `check` takes too. A stop now ends at its limit though a decode still runs. ([#628](https://github.com/monumental-archive/iiif-server/pull/628))
- **server:** `iiif-server serve --log-format json`, or `IIIF_SERVER_LOG_FORMAT=json`, writes the log as one JSON object a line, with `timestamp`, `level`, `fields` and `target`. Without it the log is the text it was. A Windows service still logs to the Event Log. ([#629](https://github.com/monumental-archive/iiif-server/pull/629))
- **server:** `iiif-server serve` takes `--jpeg-quality N`, or `IIIF_SERVER_JPEG_QUALITY`, from 1, the fewest bytes, to 100, the closest picture. It sets the quality of every JPEG answer and of the JPEG in a PDF. The default is 85, as before. ([#647](https://github.com/monumental-archive/iiif-server/pull/647))

### Changed

- **core:** make a told command a program and its arguments ([#693](https://github.com/monumental-archive/iiif-server/pull/693))
- **server:** stop connections with GracefulShutdown ([#643](https://github.com/monumental-archive/iiif-server/pull/643))

### Fixed

- the container image holds the licence texts of the server and of everything compiled into it, under `/usr/share/licenses/iiif-server/`. ([#565](https://github.com/monumental-archive/iiif-server/pull/565))
- a release may now be a container image of up to 28.5 MB unpacked, from 25 MB, for the 3.3 MB of licence texts it holds. ([#574](https://github.com/monumental-archive/iiif-server/pull/574))
- **core:** a file of no supported kind is refused with the name of every kind that is served. Before: "supported: pyramidal TIFF, JP2/HTJ2K, JPEG, PNG". Now: "supported: TIFF, JP2, JPH, JPEG 2000 codestream, HTJ2K codestream, JPEG, PNG". ([#583](https://github.com/monumental-archive/iiif-server/pull/583))
- **core:** a GIF of a picture with more than 256 colours has another palette, so other bytes: each pixel now gets the nearest colour of the palette, where before one entry was never considered. A GIF of a picture with at most 256 colours has the same pixels, and its palette may list them in another order. ([#610](https://github.com/monumental-archive/iiif-server/pull/610))
- **core:** a JPEG 2000 master in which a segment of the main header states a wrong length is refused as corrupt, as OpenJPEG and JasPer refuse it. Before, it was served as a picture. ([#615](https://github.com/monumental-archive/iiif-server/pull/615))
- **core:** A TIFF whose tiles are lossless JPEGs in YCbCr is refused, where it was served in colours no other decoder confirms. One whose lossless tiles are of any other kind but gray, or RGB at full resolution in one scan, is refused by what it is, where it was called corrupt, and with a command that converts it where libvips reads it. ([#652](https://github.com/monumental-archive/iiif-server/pull/652))
- **core:** A TIFF of several pages is served where its first image cannot be read, such as an old-style JPEG in neither strips nor tiles. Its other pages answered 500, and are now served; the first is still refused. `check` prints a line for each page, where it printed one for the file. ([#657](https://github.com/monumental-archive/iiif-server/pull/657))
- **core:** on Windows, the server and `check` no longer tell you to run what no Windows shell runs. Of a JPEG that lacks only its end marker the message ended "then convert with: { cat in.jpg; printf '\377\331'; } > out.jpg", and now ends "then write a copy of it with the two bytes FF D9 after its last". Several commands were joined by "&&", as in "opj_decompress ... && ojph_compress ...", and are now told apart, as in "opj_decompress ..., then: ojph_compress ...". Where several need libvips' `all` build, the message says "these commands need" in place of "this command needs". ([#694](https://github.com/monumental-archive/iiif-server/pull/694))
- **core:** A BMP of 16 bits to a pixel, or of 32 with masks, is served in the colours it states to the nearest of 255: 3 of 31 is now 25 and was 24. A BMP that holds a whole JPEG or PNG is served. One whose header, palette or run lengths cannot be, and one in OS/2's Huffman coding, is refused, where a wrong picture was served. ([#707](https://github.com/monumental-archive/iiif-server/pull/707))
- **core:** a JPEG with a colour profile that was repacked as a JPEG XL is served in its right colours. Its samples were rounded to 8 bits before the profile converted them, which left some more than 2 levels of 255 off. They are now rounded after. ([#716](https://github.com/monumental-archive/iiif-server/pull/716))
- **server:** the allocator is mimalloc 3 with guard pages, randomisation and double-free detection. Memory use may differ. ([#612](https://github.com/monumental-archive/iiif-server/pull/612))
- **server:** a server that is asked to stop just after it starts now stops cleanly: it finishes the requests it has and ends with status 0. Before, a signal that came just after the line that says it listens could kill it, and cut those requests off. ([#644](https://github.com/monumental-archive/iiif-server/pull/644))
- **server:** `iiif-server serve` closes a connection whose client sends no whole request for 75 seconds, or takes nothing of its answer for as long, where it kept one open for ever. `--idle-timeout SECONDS`, or `IIIF_SERVER_IDLE_TIMEOUT`, sets another limit, from 1 second. Set it above the idle keep-alive of the proxy in front. ([#641](https://github.com/monumental-archive/iiif-server/pull/641))
- **sources:** a request for a master in an object store that does not answer fails after 30 seconds, where it could hold a worker for 3 minutes. `--store-timeout SECONDS`, or `IIIF_SERVER_STORE_TIMEOUT`, sets another limit, from 1 second, for `iiif-server serve` and `check`. ([#645](https://github.com/monumental-archive/iiif-server/pull/645))

### Performance

- **core:** each worker keeps up to 8 MiB of the resizer's working memory for its next request, where every request that resized allocated its own and freed it. ([#609](https://github.com/monumental-archive/iiif-server/pull/609))

### Documentation

- say in one place what is fixed and what is not ([#607](https://github.com/monumental-archive/iiif-server/pull/607))

### Build

- drop the lint group for the move to edition 2024 ([#580](https://github.com/monumental-archive/iiif-server/pull/580))
- optimise every release build as the release is ([#606](https://github.com/monumental-archive/iiif-server/pull/606))
- track the licence texts of mimalloc 3.7.3 ([#611](https://github.com/monumental-archive/iiif-server/pull/611))
- build each outside package with one set of features ([#699](https://github.com/monumental-archive/iiif-server/pull/699))

### Dependencies

- lock file maintenance ([#553](https://github.com/monumental-archive/iiif-server/pull/553), [#555](https://github.com/monumental-archive/iiif-server/pull/555), [#559](https://github.com/monumental-archive/iiif-server/pull/559))
- update exif to =0.6.2 ([#648](https://github.com/monumental-archive/iiif-server/pull/648))

## [0.5.0](https://github.com/monumental-archive/iiif-server/compare/v0.4.1...v0.5.0) - 2026-12-28

### Added

- the server builds and is tested on Windows 10 and Windows Server 2016 or later. ([#493](https://github.com/monumental-archive/iiif-server/pull/493))
- a signed binary for Windows on x64 is published with each release. ([#544](https://github.com/monumental-archive/iiif-server/pull/544))

### Documentation

- give the image's size as it is, and warn about macos ([#537](https://github.com/monumental-archive/iiif-server/pull/537))
- name the canon's five binary targets ([#545](https://github.com/monumental-archive/iiif-server/pull/545))

### Dependencies

- lock file maintenance ([#548](https://github.com/monumental-archive/iiif-server/pull/548))

## [0.4.1](https://github.com/monumental-archive/iiif-server/compare/v0.4.0...v0.4.1) - 2026-12-27

`v0.4.0` was tagged and never published. This release carries what it held.

### Fixed

- **core:** a JPEG 2000 master that lacks whole tiles is refused as corrupt, where it was served with the missing tiles in gray. ([#524](https://github.com/monumental-archive/iiif-server/pull/524))

### Documentation

- say what verifies a release, and by a tag that exists ([#533](https://github.com/monumental-archive/iiif-server/pull/533))

### Build

- **harness:** stop compiling the decoder for a smoke test ([#529](https://github.com/monumental-archive/iiif-server/pull/529))

## [0.4.0](https://github.com/monumental-archive/iiif-server/compare/v0.3.4...v0.4.0) - 2026-12-27

### Breaking

- **core:** a tiled TIFF whose smaller images are not marked as reduced versions (NewSubfileType bit 0) is refused when opened, where it was served. `iiif-server check` names each such file and gives the `vips tiffsave --tile --pyramid` command that converts it. ([#410](https://github.com/monumental-archive/iiif-server/pull/410))
- **core:** two kinds of TIFF that could be served are refused when they are opened, each with the commands that convert it: one compressed with LZW whose tiles hold whole pixels with an extra sample of no stated meaning, and one whose tiles, counted at their whole width, are past the decoder's limit of 256 MiB, such as a small image in very large tiles. ([#417](https://github.com/monumental-archive/iiif-server/pull/417))
- **core:** a JPEG whose height is not in its header but after its image data (DNL) is refused when it is opened. Export it again from its source. ([#419](https://github.com/monumental-archive/iiif-server/pull/419))
- **core:** a JPEG whose image data is cut short, or that lacks its end marker, is refused when its pixels are asked for, where it was served. Copy it again from its source. ([#420](https://github.com/monumental-archive/iiif-server/pull/420))
- **core:** a lossless JPEG of three components that no marker and no component name says are RGB is refused. Before, it was answered 200: in the wrong colours where the file names no colour, and in the right ones where a marker says YCbCr. `check` rejects it, where it said OK. For a file that names no colour it prints a command whose copy has the right colours; a file marked YCbCr has to be made 8-bit sRGB with another tool, for libvips does not read it. ([#451](https://github.com/monumental-archive/iiif-server/pull/451))
- **server:** `serve a=b`, for a directory called `a=b`, is refused at start, because it now also means the directory `b` under the name `a`. Write it `./a=b`. `serve --dir`, for a directory called `--dir`, is refused too, because the roots stand before the first flag. Write it `./--dir`. ([#454](https://github.com/monumental-archive/iiif-server/pull/454))
- **server:** a command line with an argument that no command reads is refused with the usage text and a failure status, where the argument was ignored: `--version extra`, `healthcheck ADDR extra`, `check --x`. ([#484](https://github.com/monumental-archive/iiif-server/pull/484))
- **server:** an HTTP/1.1 request with no `Host`, and any request with two or with one that is not a host, is a 400 where it was answered. That holds for every path, so a health probe written by hand has to send a `Host`. `id` and the canonical link follow a proxy's forwarding headers where `--public-base` is not set. The `Location` of a base URI's redirect is a full address where it was a path. ([#495](https://github.com/monumental-archive/iiif-server/pull/495))
- **sources:** `--endpoint` beside a root that is not in S3, a local directory included, is refused at start, where it was ignored. Remove the flag. An `s3://` root with an empty segment in its prefix, as in `s3://bucket/a//`, is refused too. Write it with single slashes. ([#445](https://github.com/monumental-archive/iiif-server/pull/445))
- **sources:** an object stored under a percent-encoded name is no longer found by the decoded one. The key that is literally `%C3%A9.tif` was found by the identifier `é.tif`, and is now found by the identifier `%C3%A9.tif`, which a URI spells `%25C3%25A9.tif`. ([#485](https://github.com/monumental-archive/iiif-server/pull/485))
- **sources:** `info.json` can answer 503 with `Retry-After` when the decode pool is full, as an image does. ([#498](https://github.com/monumental-archive/iiif-server/pull/498))

### Added

- signed binaries for Linux (x64, arm64) and macOS (x64, arm64) are published with each release. ([#482](https://github.com/monumental-archive/iiif-server/pull/482))
- **core:** serve the listed source formats, refuse the rest ([#414](https://github.com/monumental-archive/iiif-server/pull/414))
- **server:** each flag of `serve` can be set by an environment variable: `IIIF_SERVER_MAX_WIDTH=4096` does what `--max-width 4096` does. A flag holds over its variable, and a message about a bad value names the one that gave it. In the container image every variable takes effect but `IIIF_SERVER_BIND`, because the image's command gives `--bind`. ([#444](https://github.com/monumental-archive/iiif-server/pull/444))
- **server:** one server can serve several roots, each under a name: `serve maps=./maps photos=s3://bucket/prefix`. The name is the first segment of the identifier, so `sheet1.tif` in `./maps` is `/iiif/3/maps%2Fsheet1.tif/info.json`. A server with one root is unchanged. ([#454](https://github.com/monumental-archive/iiif-server/pull/454))
- **server:** `check` inspects masters in a bucket, by the address `serve` takes: `iiif-server check s3://bucket/prefix`, or `gs://` or `az://`. It prints for each object what it prints for a file. For a folder that the store's client cannot list, it says why. ([#503](https://github.com/monumental-archive/iiif-server/pull/503))
- **sources:** `serve` reads masters from Google Cloud Storage (`gs://bucket/prefix`) and Azure Blob Storage (`az://container/prefix`), with credentials from the environment. Before, such a root was taken for a directory that does not exist. ([#445](https://github.com/monumental-archive/iiif-server/pull/445))

### Changed

- **core:** carry an image's sides as nonzero numbers ([#453](https://github.com/monumental-archive/iiif-server/pull/453))

### Fixed

- the canonical link and the `ETag` of a `color` request are those of `default`, and so are those of a `gray` request on a master decoded to one channel, as a gray TIFF, PNG or JPEG 2000 is. Before, `full/200,/0/color.png` named itself as canonical, and one picture had two tags. ([#490](https://github.com/monumental-archive/iiif-server/pull/490))
- `info.json` lists five extra features where it listed eight. `regionSquare`, `sizeByConfinedWh` and `sizeByWh` are part of level 2, which the document already names. ([#490](https://github.com/monumental-archive/iiif-server/pull/490))
- a 400 for a number out of range says so. A rotation of 361 is answered `rotation is past 360 degrees: "361"`, where it was `malformed rotation: "361"`. ([#490](https://github.com/monumental-archive/iiif-server/pull/490))
- a region or a size may name a number of any length. `0,0,4294967296,10/max/0/default.jpg` is served, cropped at the image's edge, where it was `400 malformed region: "0,0,4294967296,10"`. ([#490](https://github.com/monumental-archive/iiif-server/pull/490))
- **core:** state a master's levels once, when it is opened ([#410](https://github.com/monumental-archive/iiif-server/pull/410))
- **core:** place a JP2 on its reference grid ([#416](https://github.com/monumental-archive/iiif-server/pull/416))
- **core:** read lzw tiles that the image's edge cuts ([#417](https://github.com/monumental-archive/iiif-server/pull/417))
- **core:** read only the header when a plain master is opened ([#419](https://github.com/monumental-archive/iiif-server/pull/419))
- **core:** refuse a JPEG whose image data is cut short ([#420](https://github.com/monumental-archive/iiif-server/pull/420))
- **core:** scale a side in whole numbers ([#429](https://github.com/monumental-archive/iiif-server/pull/429))
- **core:** name a conversion command only where a test proves it ([#437](https://github.com/monumental-archive/iiif-server/pull/437))
- **core:** advise on large one-level tiffs and lossless jp2s ([#439](https://github.com/monumental-archive/iiif-server/pull/439))
- **core:** `check` and the refusal of a master too large to decode whole name a command that works for a PNG with transparency. Before, it was `vips tiffsave "in.png[fail_on=warning]" out.tif --tile --pyramid --compression deflate`, whose copy the server refused. Now `vips cast`, `vips flatten`, `vips round` and `vips cast` come before it, and the copy has the pixels served from the PNG. ([#446](https://github.com/monumental-archive/iiif-server/pull/446))
- **core:** a large CMYK, YCCK or lossless YCbCr JPEG, and a PNG with 16-bit alpha, is told "make it 8-bit gray or sRGB first, then convert with" and the command. Before, it was told the command alone, whose copy was refused, failed or had other colours. ([#446](https://github.com/monumental-archive/iiif-server/pull/446))
- **core:** the commands for a TIFF with alpha round to the nearest. Before, `vips flatten` alone made a copy up to 1 darker in each sample. ([#446](https://github.com/monumental-archive/iiif-server/pull/446))
- **core:** a JP2 whose subsampled component starts late is told "encode it again from its source, at the grid's origin or with no component subsampled". Before, it was told `opj_decompress -i in.jp2 -o plain.ppm` and `vips tiffsave`, whose copy was 1 off in places. ([#446](https://github.com/monumental-archive/iiif-server/pull/446))
- **core:** refuse a lossless jpeg that is not said to be rgb ([#451](https://github.com/monumental-archive/iiif-server/pull/451))
- **core:** a TIFF in CIELab of 8 or 16 bits, in 8-bit CMYK multiplied by its alpha, or in RGB compressed as JPEG 2000, is told "make it 8-bit gray or sRGB first, then convert with" and the command. Before, it was told commands alone, whose copy was off in colour: by up to 89 of 255 for 8-bit CIELab, and by 1 to 3 for the others. ([#455](https://github.com/monumental-archive/iiif-server/pull/455))
- **core:** a large PNG with 16-bit alpha is told commands that make a copy with its pixels: `vips msb`, and then those of an 8-bit one. Before, it was told to be made 8-bit gray or sRGB first. ([#455](https://github.com/monumental-archive/iiif-server/pull/455))
- **core:** the commands that lay a picture over white begin with `vips cast` to `double`. Before, it was to `float`, and a copy of a TIFF with 16-bit alpha was 1 off in a few samples of a million. ([#455](https://github.com/monumental-archive/iiif-server/pull/455))
- **core:** a JP2 with a component-mapping box and no palette is refused as corrupt, by the server and by `check`. Before, it was served as a gray image. ([#486](https://github.com/monumental-archive/iiif-server/pull/486))
- **core:** a JP2 with a palette and no component-mapping box is refused as corrupt, in words that name the missing box. Before, it was refused as "a JP2 of 0 channels", with a command to convert it. ([#486](https://github.com/monumental-archive/iiif-server/pull/486))
- **core:** a JP2 with a header segment whose length is wrong is refused as corrupt. Before, one whose image lies at its grid's origin was served. ([#486](https://github.com/monumental-archive/iiif-server/pull/486))
- **core:** a JP2 output above about 24 megapixels is made. Before, it was a 500. ([#492](https://github.com/monumental-archive/iiif-server/pull/492))
- **core:** a large GIF is made in a small part of the time it took, its colours chosen from a sample of the picture. A gray picture, or one of at most 256 colours, is still exact. ([#492](https://github.com/monumental-archive/iiif-server/pull/492))
- **core:** a PNG is made in a small part of the time it took. That of a photograph is about 13% larger. ([#492](https://github.com/monumental-archive/iiif-server/pull/492))
- **core:** a request whose region, size, rotation, quality or format is percent-encoded, as browsers send a `^`, is served, where it was refused as malformed: `full/%5Emax/0/default.jpg` was a 400 and is now the image of `full/^max/0/default.jpg`. ([#515](https://github.com/monumental-archive/iiif-server/pull/515))
- **core:** a gray JPEG master is served as a gray picture. Its PNG, JPEG and TIFF answers hold one channel where they held three, so they are smaller, and `default` and `gray` are one file with one canonical link and one `ETag`. ([#513](https://github.com/monumental-archive/iiif-server/pull/513))
- **core:** A TIFF pyramid of a picture one pixel high or wide, as GDAL writes it, is served; it was refused as unsupported. A TIFF pyramid whose level is another kind of picture than its first image, gray below RGB or RGB below gray, is refused when it is opened; it was served, with its colours changing with the size asked for. ([#512](https://github.com/monumental-archive/iiif-server/pull/512))
- **server:** read every line of a list-valued header ([#427](https://github.com/monumental-archive/iiif-server/pull/427))
- **server:** report a directory whose listing fails part-way ([#426](https://github.com/monumental-archive/iiif-server/pull/426))
- **server:** `iiif-server check` reads every path it is given. Before, `check a.jpg b.jpg` checked `a.jpg`, said nothing of `b.jpg`, and ended `checked 1 file(s), 0 rejected` with status 0. Now each has its line, the last line counts both, and the status is a failure where either is rejected. ([#484](https://github.com/monumental-archive/iiif-server/pull/484))
- **server:** behind a proxy, `info.json` and the canonical link name the address the proxy forwards, by `Forwarded` or by `X-Forwarded-Proto` and `X-Forwarded-Host`. With the nginx recipe of the deployment document, `id` was `http://host.docker.internal:6390/iiif/3/a.tif`, the address of the proxy's upstream, and is `https://images.example.org/iiif/3/a.tif`. The recipe has two new lines, which an existing proxy needs too. ([#495](https://github.com/monumental-archive/iiif-server/pull/495))
- **server:** the redirect from an image's base URI leads to its document under a path prefix too. With `--public-base https://example.org/images`, `/iiif/3/a.tif` led to `/iiif/3/a.tif/info.json`, outside the prefix, and now leads to `https://example.org/images/iiif/3/a.tif/info.json`. ([#495](https://github.com/monumental-archive/iiif-server/pull/495))
- **sources:** a master in a bucket is found by its own name, whatever letters it has. For the object `é.tif`, `/iiif/3/%C3%A9.tif/info.json` was a 404 and is now a 200. ([#485](https://github.com/monumental-archive/iiif-server/pull/485))
- **sources:** a master in a bucket is read by range, where a request needs it, and is no longer downloaded whole for each request. One tile of a 178 MB pyramidal TIFF fetched 178,208,300 bytes; it fetches 262,144 at first, and none when it is asked for again. The parts read last are kept in memory, 256 MiB of them unless `--source-cache` (or `IIIF_SERVER_SOURCE_CACHE`) gives another number of bytes; 0 keeps none. ([#498](https://github.com/monumental-archive/iiif-server/pull/498))

### Documentation

- drop counts of the tree from the assurance case ([#425](https://github.com/monumental-archive/iiif-server/pull/425))
- state the fuzz evidence without figures that move ([#428](https://github.com/monumental-archive/iiif-server/pull/428))
- say the gate mutates what a change touches ([#480](https://github.com/monumental-archive/iiif-server/pull/480))
- make the roadmap and the fuzzing paragraph true again ([#481](https://github.com/monumental-archive/iiif-server/pull/481))
- say what to do when one of our checks is red ([#504](https://github.com/monumental-archive/iiif-server/pull/504))

### Build

- give the fuzz harness the version of the workspace ([#517](https://github.com/monumental-archive/iiif-server/pull/517))

### Dependencies

- pin futures-util to =0.3.34 ([#502](https://github.com/monumental-archive/iiif-server/pull/502))
- a JP2 of up to 255 quality layers is served, where one of more than 32 was refused as corrupt. The JPEG 2000 decoder moves to `j2k` 0.15.1, a security release by its own notes: a crafted master of 130 bytes took half a minute of a decode worker for each request of it, and is now answered at once. ([#508](https://github.com/monumental-archive/iiif-server/pull/508))

## [0.3.4](https://github.com/monumental-archive/iiif-server/compare/v0.3.3...v0.3.4) - 2026-12-25

### Changed

- make raster one struct with a fieldless layout ([#324](https://github.com/monumental-archive/iiif-server/pull/324))
- excuse no lint for the whole crate ([#349](https://github.com/monumental-archive/iiif-server/pull/349))
- clear the surviving mutants of the request path ([#367](https://github.com/monumental-archive/iiif-server/pull/367))
- clear the surviving mutants of the raster ([#376](https://github.com/monumental-archive/iiif-server/pull/376))
- move the command line into a tested module ([#368](https://github.com/monumental-archive/iiif-server/pull/368))

### Fixed

- lock file maintenance ([#303](https://github.com/monumental-archive/iiif-server/pull/303))
- update j2k to 0.15.0 and the minimum rust to 1.97 ([#325](https://github.com/monumental-archive/iiif-server/pull/325))
- return the region when a confined box exceeds it ([#347](https://github.com/monumental-archive/iiif-server/pull/347))
- pin divan to =0.1.21 ([#363](https://github.com/monumental-archive/iiif-server/pull/363))
- pin tempfile to =3.27.0 ([#364](https://github.com/monumental-archive/iiif-server/pull/364))
- read the image check's info.json as json ([#386](https://github.com/monumental-archive/iiif-server/pull/386))
- judge a size request by its result, not its spelling ([#389](https://github.com/monumental-archive/iiif-server/pull/389))
- answer 404 for a name that is no regular file ([#398](https://github.com/monumental-archive/iiif-server/pull/398))
- state once what each kind of answer carries ([#399](https://github.com/monumental-archive/iiif-server/pull/399))
- check each real file once, in name order ([#403](https://github.com/monumental-archive/iiif-server/pull/403))
- apply quality after rotation, and keep rasters whole ([#401](https://github.com/monumental-archive/iiif-server/pull/401))
- refuse flag values the server cannot run with ([#406](https://github.com/monumental-archive/iiif-server/pull/406))
- name the bound address in the start line ([#408](https://github.com/monumental-archive/iiif-server/pull/408))
- write what a command says to streams it is given ([#409](https://github.com/monumental-archive/iiif-server/pull/409))

### Performance

- do the per-sample arithmetic in whole numbers ([#407](https://github.com/monumental-archive/iiif-server/pull/407))

### Documentation

- give a fresh clone setup lines that work ([#313](https://github.com/monumental-archive/iiif-server/pull/313))
- state the zero-c rule and the clippy count as they are ([#319](https://github.com/monumental-archive/iiif-server/pull/319))
- record the measured regression-test answer ([#332](https://github.com/monumental-archive/iiif-server/pull/332))
- stop copying moving figures into best practices ([#340](https://github.com/monumental-archive/iiif-server/pull/340))
- restore the iiif validator shields on the gate test ([#354](https://github.com/monumental-archive/iiif-server/pull/354))
- classify the TLS provider's C as trusted compute ([#385](https://github.com/monumental-archive/iiif-server/pull/385))
- make the design spec and roadmap say what is built ([#394](https://github.com/monumental-archive/iiif-server/pull/394))
- show the engine in use on the crate's front page ([#387](https://github.com/monumental-archive/iiif-server/pull/387))

### Testing

- pin every pixel of a rotated image ([#323](https://github.com/monumental-archive/iiif-server/pull/323))
- run the doc tests once, with warnings as errors ([#326](https://github.com/monumental-archive/iiif-server/pull/326))
- run the official iiif validators on every pull request ([#352](https://github.com/monumental-archive/iiif-server/pull/352))
- run the libjpeg and openjpeg comparisons in the gate ([#356](https://github.com/monumental-archive/iiif-server/pull/356))
- time five image requests with mise run bench ([#358](https://github.com/monumental-archive/iiif-server/pull/358))
- cover the storage backends over real files and s3 ([#362](https://github.com/monumental-archive/iiif-server/pull/362))
- clear the simple, jp2 and encode mutants ([#369](https://github.com/monumental-archive/iiif-server/pull/369))
- assert what the handler and metrics compute ([#371](https://github.com/monumental-archive/iiif-server/pull/371))
- kill the mutants left in codec.rs and pipeline.rs ([#377](https://github.com/monumental-archive/iiif-server/pull/377))
- drop the fixture digests file nothing reads ([#388](https://github.com/monumental-archive/iiif-server/pull/388))
- compare speed with the last release every week ([#395](https://github.com/monumental-archive/iiif-server/pull/395))

### Build

- follow the IIIF validator's branch and lock its commit ([#384](https://github.com/monumental-archive/iiif-server/pull/384))

### CI

- add llvm-tools to the nightly so the branch floor is held ([#333](https://github.com/monumental-archive/iiif-server/pull/333))
- check the built image with a tested rust program ([#360](https://github.com/monumental-archive/iiif-server/pull/360))
- install the rust toolchains without their html docs ([#366](https://github.com/monumental-archive/iiif-server/pull/366))

### Dependencies

- update github/codeql-action to v4.39.7 ([#305](https://github.com/monumental-archive/iiif-server/pull/305))
- update rust to 1.100.1 ([#330](https://github.com/monumental-archive/iiif-server/pull/330))
- update alpine to deacde4 ([#357](https://github.com/monumental-archive/iiif-server/pull/357))

## [0.3.3](https://github.com/monumental-archive/iiif-server/compare/v0.3.2...v0.3.3) - 2026-12-18

### Fixed

- lock file maintenance ([#279](https://github.com/monumental-archive/iiif-server/pull/279))

## [0.3.2](https://github.com/monumental-archive/iiif-server/compare/v0.3.1...v0.3.2) - 2026-12-17

### Fixed

- lock file maintenance ([#267](https://github.com/monumental-archive/iiif-server/pull/267))
- update serde_json to 1.0.157 [security] ([#280](https://github.com/monumental-archive/iiif-server/pull/280))
- update image-webp to 0.2.5 ([#286](https://github.com/monumental-archive/iiif-server/pull/286))
- update rustls to 0.23.47 ([#288](https://github.com/monumental-archive/iiif-server/pull/288))
- update hyper to 1.13.1 ([#293](https://github.com/monumental-archive/iiif-server/pull/293))
- update serde to 1.0.230 ([#295](https://github.com/monumental-archive/iiif-server/pull/295))
- update hyper-util to 0.1.22 ([#297](https://github.com/monumental-archive/iiif-server/pull/297))
- refresh locks past yanked and advised crates ([#298](https://github.com/monumental-archive/iiif-server/pull/298))

### Documentation

- point CLAUDE.md at the org's code standard ([#276](https://github.com/monumental-archive/iiif-server/pull/276))

### CI

- run the tests under cargo-nextest, doctests as test:doc ([#284](https://github.com/monumental-archive/iiif-server/pull/284))

### Dependencies

- update ossf/scorecard-action to v2.6.0 ([#255](https://github.com/monumental-archive/iiif-server/pull/255))
- update docker/dockerfile to 572cebb ([#258](https://github.com/monumental-archive/iiif-server/pull/258))
- update github/codeql-action to v4.39.4 ([#259](https://github.com/monumental-archive/iiif-server/pull/259))
- update eclipse-temurin to f3dd083 ([#260](https://github.com/monumental-archive/iiif-server/pull/260))
- update github/codeql-action to v4.39.5 ([#269](https://github.com/monumental-archive/iiif-server/pull/269))
- update cargo-auditable to v0.7.8 ([#270](https://github.com/monumental-archive/iiif-server/pull/270))
- update conda:libvips to 8.18.8 ([#273](https://github.com/monumental-archive/iiif-server/pull/273))
- update conda:libvips to 8.19.0 ([#282](https://github.com/monumental-archive/iiif-server/pull/282))
- update maven to cb4a3b0 ([#287](https://github.com/monumental-archive/iiif-server/pull/287))
- update eclipse-temurin to 22979b6 ([#291](https://github.com/monumental-archive/iiif-server/pull/291))
- update alpine to v3.25 ([#292](https://github.com/monumental-archive/iiif-server/pull/292))
- update github/codeql-action to v4.39.6 ([#296](https://github.com/monumental-archive/iiif-server/pull/296))

## [0.3.1](https://github.com/monumental-archive/iiif-server/compare/v0.3.0...v0.3.1) - 2026-11-23

### Changed

- turn the five inner allows into expects ([#228](https://github.com/monumental-archive/iiif-server/pull/228))
- drop dead single_call_fn and test-module expectations ([#247](https://github.com/monumental-archive/iiif-server/pull/247))

### Fixed

- update url to 2.5.9 (#239) ([#240](https://github.com/monumental-archive/iiif-server/pull/240))
- lock file maintenance ([#243](https://github.com/monumental-archive/iiif-server/pull/243))

### Documentation

- record the concept doi minted by the first release ([#211](https://github.com/monumental-archive/iiif-server/pull/211))

### Testing

- commit a seed corpus for all four fuzz targets ([#232](https://github.com/monumental-archive/iiif-server/pull/232))

### Build

- hold the fuzz crate to the clippy ladder and deny ([#241](https://github.com/monumental-archive/iiif-server/pull/241))

### Dependencies

- update maven to 851ccd7 ([#221](https://github.com/monumental-archive/iiif-server/pull/221))
- update conda:libvips to 8.18.7 ([#225](https://github.com/monumental-archive/iiif-server/pull/225))

## [0.3.0](https://github.com/monumental-archive/iiif-server/compare/v0.2.4...v0.3.0) - 2026-11-15

### Added

- make iiif-server citable with a version doi per release ([#208](https://github.com/monumental-archive/iiif-server/pull/208))

### Documentation

- wear the openssf best practices badge ([#199](https://github.com/monumental-archive/iiif-server/pull/199))
- cite where each assurance-case control runs today ([#201](https://github.com/monumental-archive/iiif-server/pull/201))

## [0.2.4](https://github.com/monumental-archive/iiif-server/compare/v0.2.3...v0.2.4) - 2026-11-15

### Fixed

- lock file maintenance ([#144](https://github.com/monumental-archive/iiif-server/pull/144))

### Documentation

- add the best practices self-attestation file ([#197](https://github.com/monumental-archive/iiif-server/pull/197))

### CI

- adopt the scheduled security release ([#195](https://github.com/monumental-archive/iiif-server/pull/195))

### Dependencies

- update alpine to f59abe6 ([#192](https://github.com/monumental-archive/iiif-server/pull/192))

## [0.2.3](https://github.com/monumental-archive/iiif-server/compare/v0.2.2...v0.2.3) - 2026-11-14

### Fixed

- validate the published image, not a local tag ([#133](https://github.com/monumental-archive/iiif-server/pull/133))
- lock file maintenance ([#138](https://github.com/monumental-archive/iiif-server/pull/138))
- update hyper to 1 ([#147](https://github.com/monumental-archive/iiif-server/pull/147))
- update rustls to 0.23 ([#148](https://github.com/monumental-archive/iiif-server/pull/148))
- update rustls to 0.23 [security] ([#149](https://github.com/monumental-archive/iiif-server/pull/149))
- update tokio to 1 ([#163](https://github.com/monumental-archive/iiif-server/pull/163))
- update serde_json to 1 ([#169](https://github.com/monumental-archive/iiif-server/pull/169))
- update tokio to 1 [security] ([#172](https://github.com/monumental-archive/iiif-server/pull/172))
- update serde_json to 1 ([#171](https://github.com/monumental-archive/iiif-server/pull/171))
- update rustls to 0.23 [security] ([#167](https://github.com/monumental-archive/iiif-server/pull/167))
- update hyper to 1 ([#166](https://github.com/monumental-archive/iiif-server/pull/166))
- update tokio to 1 ([#179](https://github.com/monumental-archive/iiif-server/pull/179))
- refresh the lockfile and move proptest to 1.12 ([#182](https://github.com/monumental-archive/iiif-server/pull/182))
- let the fixture root's lock opt-out survive the belt ([#184](https://github.com/monumental-archive/iiif-server/pull/184))

### Documentation

- adopt the generated badge block ([#186](https://github.com/monumental-archive/iiif-server/pull/186))

### Build

- pin the toolchain the declared rust-version names ([#175](https://github.com/monumental-archive/iiif-server/pull/175))

### CI

- run the gate for the merge queue ([#174](https://github.com/monumental-archive/iiif-server/pull/174))

### Dependencies

- update github/codeql-action to v4.37.8 ([#142](https://github.com/monumental-archive/iiif-server/pull/142))
- update eclipse-temurin to b4c93a5 ([#143](https://github.com/monumental-archive/iiif-server/pull/143))
- update maven to 8f6ac12 ([#145](https://github.com/monumental-archive/iiif-server/pull/145))
- update github/codeql-action to v4.37.9 ([#146](https://github.com/monumental-archive/iiif-server/pull/146))
- update github/codeql-action to v4.38.0 ([#151](https://github.com/monumental-archive/iiif-server/pull/151))
- update cargo:cargo-auditable to 0.7.6 ([#153](https://github.com/monumental-archive/iiif-server/pull/153))
- update maven to c2a2c58 ([#155](https://github.com/monumental-archive/iiif-server/pull/155))
- update github/codeql-action to v4.38.1 ([#156](https://github.com/monumental-archive/iiif-server/pull/156))
- update alpine to 294b683 ([#157](https://github.com/monumental-archive/iiif-server/pull/157))
- update eclipse-temurin to b573af9 ([#158](https://github.com/monumental-archive/iiif-server/pull/158))
- update github/codeql-action to v4.38.2 ([#159](https://github.com/monumental-archive/iiif-server/pull/159))
- update docker/dockerfile to 4edf897 ([#161](https://github.com/monumental-archive/iiif-server/pull/161))
- update cargo:cargo-auditable to 0.7.7 ([#162](https://github.com/monumental-archive/iiif-server/pull/162))
- update eclipse-temurin to d9a39a2 ([#164](https://github.com/monumental-archive/iiif-server/pull/164))
- update maven to 9b48777 ([#165](https://github.com/monumental-archive/iiif-server/pull/165))
- update github/codeql-action to v4.38.3 ([#168](https://github.com/monumental-archive/iiif-server/pull/168))
- update github/codeql-action to v4.39.3 ([#177](https://github.com/monumental-archive/iiif-server/pull/177))
- update ossf/scorecard-action to v2.5.0 ([#178](https://github.com/monumental-archive/iiif-server/pull/178))
- update ubuntu to 26.04 ([#180](https://github.com/monumental-archive/iiif-server/pull/180))

## [0.2.2](https://github.com/monumental-archive/iiif-server/compare/v0.2.1...v0.2.2) - 2026-08-21

### Fixed

- update h2 to 0.4.18 for RUSTSEC-2026-0258 ([#131](https://github.com/monumental-archive/iiif-server/pull/131))

## [0.2.1](https://github.com/monumental-archive/iiif-server/compare/v0.2.0...v0.2.1) - 2026-08-21

### Fixed

- update http-body-util to 0.1 ([#126](https://github.com/monumental-archive/iiif-server/pull/126))
- declare the image binary and pin canon v1.58.1 ([#128](https://github.com/monumental-archive/iiif-server/pull/128))

### Dependencies

- update alpine to v3.24 ([#130](https://github.com/monumental-archive/iiif-server/pull/130))

## [0.2.0](https://github.com/monumental-archive/iiif-server/compare/v0.1.0...v0.2.0) - 2026-08-21

### Added

- cooldown 14 days -> 7 (mise leg, three-layer policy) ([#79](https://github.com/monumental-archive/iiif-server/pull/79))
- add CodeQL SAST workflow (rust + actions, build-mode none) ([#97](https://github.com/monumental-archive/iiif-server/pull/97))
- run OpenSSF Scorecard weekly and publish the result ([#99](https://github.com/monumental-archive/iiif-server/pull/99))

### Fixed

- commit fuzz/Cargo.lock and gate the harness --locked ([#84](https://github.com/monumental-archive/iiif-server/pull/84))
- changelog template emits malformed markdown from the second release on ([#96](https://github.com/monumental-archive/iiif-server/pull/96))
- unjam the mise-action comments in scheduled.yml ([#100](https://github.com/monumental-archive/iiif-server/pull/100))
- derive egress allowlists for codeql and scorecard, switch to block ([#108](https://github.com/monumental-archive/iiif-server/pull/108))
- restore egress-policy block across the release path from audit data ([#110](https://github.com/monumental-archive/iiif-server/pull/110))

### Documentation

- add CLAUDE.md (agent guidance: commands, ground rules, architecture) ([#85](https://github.com/monumental-archive/iiif-server/pull/85))
- Best Practices doc pack (CoC, governance, roadmap, assurance case) ([#98](https://github.com/monumental-archive/iiif-server/pull/98))
- add the README badge row now that each one is backed ([#101](https://github.com/monumental-archive/iiif-server/pull/101))
- fix two stale references ([#109](https://github.com/monumental-archive/iiif-server/pull/109))
- the licensing pass — AGPL FAQ, plus the task ci correction ([#112](https://github.com/monumental-archive/iiif-server/pull/112))
- state the Branch-Protection ceiling; unbreak lychee on the AGPL text ([#114](https://github.com/monumental-archive/iiif-server/pull/114))

### CI

- assert the image size so the under-25MB claim cannot rot ([#113](https://github.com/monumental-archive/iiif-server/pull/113))
- conform to the org gate and declare the oci-image class ([#119](https://github.com/monumental-archive/iiif-server/pull/119))

### Dependencies

- update eclipse-temurin:25-jre-noble docker digest to fbcf915 ([#86](https://github.com/monumental-archive/iiif-server/pull/86))
- sweep every pin to current — actions, mise tools, both lockfiles ([#94](https://github.com/monumental-archive/iiif-server/pull/94))
- update dependency jdx/mise to v2026.8.0 ([#116](https://github.com/monumental-archive/iiif-server/pull/116))
- update mise tools ([#117](https://github.com/monumental-archive/iiif-server/pull/117))
- update docker/dockerfile to ecfaec9 ([#121](https://github.com/monumental-archive/iiif-server/pull/121))

## [0.1.0](https://github.com/monumental-archive/iiif-server/releases/tag/v0.1.0) - 2026-08-01

### Added

- workspace skeleton — typed grammar, identifier rules, source seam
- the first pixel path — pyramid TIFF to HTTP tile
- official IIIF validator wired from git — v3 level 2 green, 33/33
- JPEG-in-TIFF verified — and it caught a real color bug
- j2k vs OpenJPEG — bit-exact, fast, Plan B stays shelved
- object-store range-read profile vs MinIO
- M1 Link headers + HTTP semantics tests; mimalloc ships (bench-decided)
- the codec seam — JP2/HTJ2K serving, plain JPEG/PNG masters
- the v2.1 endpoint — both official validators green
- the completionist sweep — full compliance table shipped
- HTTP caching correctness — ETags, conditionals, Cache-Control
- /metrics — the frozen observability surface
- object-store serving — s3:// roots, pixel-verified e2e
- iiif-server check — offline master inspection
- fuzzing — and it found a real 25 GB decompression bomb
- adopt shared preset (github>CarlAllenn/renovate-config) (#17) ([#17](https://github.com/monumental-archive/iiif-server/pull/17))
- every tile grid takes the region fast path (#22) ([#22](https://github.com/monumental-archive/iiif-server/pull/22))
- task baseline de-drift — ci umbrella, per-tool lint tasks, fingerprint every gate (#24) ([#24](https://github.com/monumental-archive/iiif-server/pull/24))
- lefthook baseline — universal lint layer consumed live via remotes (#27) ([#27](https://github.com/monumental-archive/iiif-server/pull/27))
- adopt cargo-deny supply-chain baseline (renovate-config#5) (#30) ([#30](https://github.com/monumental-archive/iiif-server/pull/30))
- harden-runner block mode (renovate-config#6) (#31) ([#31](https://github.com/monumental-archive/iiif-server/pull/31))
- scanner baseline — gitleaks, machete, lychee (#7) (#32) ([#32](https://github.com/monumental-archive/iiif-server/pull/32))
- #8 tooling baseline — full lint canon, rustfmt, fuzz CI, SBOM (#34) ([#34](https://github.com/monumental-archive/iiif-server/pull/34))
- JP2 zoom-outs decode to the ladder's full depth, not the 1/8 cap (#40) ([#40](https://github.com/monumental-archive/iiif-server/pull/40))
- official container image, release pipeline, and installer (#49) ([#49](https://github.com/monumental-archive/iiif-server/pull/49))

### CI

- lint+test on x86-64 and arm64, digest-pinned, MSRV job
- validator job name reflects that both API versions run

### Dependencies

- pin dependencies (#6) ([#6](https://github.com/monumental-archive/iiif-server/pull/6))
- update actions/upload-artifact digest to 043fb46 (#7) ([#7](https://github.com/monumental-archive/iiif-server/pull/7))
- update dependency aqua:taiki-e/cargo-llvm-cov to v0.8.7 (#35) ([#35](https://github.com/monumental-archive/iiif-server/pull/35))

### Documentation

- founding design spec from scoping session
- amend founding spec — full dependency evaluation, public-from-start
- license decision — AGPL-3.0-only, CLA for external contributions
- close M0 ambiguities — CLA mechanism, test-fixture provenance
- AGPL-3.0-only license + Apache-ICLA-derived CLA
- reflow prose to 120 columns for markdownlint
- session build report
- record the filed upstream issue and the fast-path-only caveat (#5) ([#5](https://github.com/monumental-archive/iiif-server/pull/5))
- head-to-head eval vs Cantaloupe — the partial-grid numbers (#11) ([#11](https://github.com/monumental-archive/iiif-server/pull/11))
- freshness pass — three catches not one, gate revisit happened, j2k bug filed (#16) ([#16](https://github.com/monumental-archive/iiif-server/pull/16))
- drop stale fallback-path wording in eval corpus comment (#23) ([#23](https://github.com/monumental-archive/iiif-server/pull/23))
- ci badge in README (#26) ([#26](https://github.com/monumental-archive/iiif-server/pull/26))
- eval rerun after the decode-stack changes; sharpen the HTJ2K claim (#42) ([#42](https://github.com/monumental-archive/iiif-server/pull/42))

### Fixed

- conda fixture tools get their own config root
- validator script installs fixture tools explicitly
- never fingerprint lint:deny — RustSec DB is an unseen input; weekly scheduled gate (#25) ([#25](https://github.com/monumental-archive/iiif-server/pull/25))
- drop en-GB_to_en-US dictionary — the house dialect is en-GB (#29) ([#29](https://github.com/monumental-archive/iiif-server/pull/29))
- taplo-stable comment style in [tools] — Renovate bumps broke alignment (#36) ([#36](https://github.com/monumental-archive/iiif-server/pull/36))
- resource-ceiling refusals answer 403, not 500 corrupt master (#12) (#39) ([#39](https://github.com/monumental-archive/iiif-server/pull/39))
- sign the Release PR commit via the GitHub API (#51) ([#51](https://github.com/monumental-archive/iiif-server/pull/51))
- lowercase the image name; reset for a clean 0.1.0 (#54) ([#54](https://github.com/monumental-archive/iiif-server/pull/54))
- audit egress for one run; drop unused tool installs (#56) ([#56](https://github.com/monumental-archive/iiif-server/pull/56))
- scan via mise-pinned trivy on PRs; cosign from mise (#58) ([#58](https://github.com/monumental-archive/iiif-server/pull/58))
- real conformance evidence, enforced egress (#60) ([#60](https://github.com/monumental-archive/iiif-server/pull/60))
- export STAGING to the embedded python (#61) ([#61](https://github.com/monumental-archive/iiif-server/pull/61))
- use the observed endpoints, not a filtered version (#63) ([#63](https://github.com/monumental-archive/iiif-server/pull/63))
- use the complete observed endpoint list (#65) ([#65](https://github.com/monumental-archive/iiif-server/pull/65))
- audit egress everywhere; binaries job mise hosts (#67) ([#67](https://github.com/monumental-archive/iiif-server/pull/67))

### Miscellaneous

- tooling standup — pinned, locked, max enforcement
- port the proven pieces from edtf and monumental-archive (#9) ([#9](https://github.com/monumental-archive/iiif-server/pull/9))
- rust toolchain surfaces as a PR, not a dashboard line (#10) ([#10](https://github.com/monumental-archive/iiif-server/pull/10))
- adopt max-enforcement linter baseline from renovate-config (#28) ([#28](https://github.com/monumental-archive/iiif-server/pull/28))
- de-drift the mise settings block to canon (#43) ([#43](https://github.com/monumental-archive/iiif-server/pull/43))

### Performance

- adaptive codec parallelism; M2 libvips gate measured honestly
