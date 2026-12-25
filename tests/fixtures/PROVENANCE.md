# Where the fixtures came from

An entry here records how a fixture was made, so that it can be made
again.

## `iiif_validator_reference.tif`

The reference image of the official IIIF validator, which both of its
suites compare every response with. It is another project's work.

- **Source:** `html/67352ccc-d1b0-11e1-89ae-279075081939.png` in
  [IIIF/image-validator](https://github.com/IIIF/image-validator) at
  commit `f05e365a1cb28f8707cbd50466a86d8f611d1ab8`, SHA-256
  `c67abb4dc9650b4d69b46a4ef0453428ea860d63b02ac406d3e0d7425167d736`.

- **Tool:** libvips 8.19.0 (`conda:libvips`), once, on 2026-12-22. A
  second run wrote the same bytes.

- **Command:**

  ```bash
  vips tiffsave 67352ccc-d1b0-11e1-89ae-279075081939.png \
    iiif_validator_reference.tif \
    --tile --tile-width 256 --tile-height 256 \
    --pyramid --compression deflate
  ```

- **Licence:** Apache-2.0, the licence of the source repository. That
  repository states no copyright line: the appendix of its `LICENSE.txt`
  is the unfilled template, and it has no `NOTICE` or `AUTHORS` file.
  `IIIF Contributors`, the holder [REUSE.toml](../../REUSE.toml) names,
  is the `author` in its `setup.py`.

In the entries below, `$tmp` is a scratch directory and the commands run
in this one.

## `jpeg_tiff_*`

JPEG-in-TIFF pyramids, and libjpeg's decodes of two regions of each. Read
by `crates/core/tests/jpeg_tiff_vs_libjpeg.rs`.

- **Source:** a smooth 2048×1536 pattern, so that JPEG's error is bounded
  and every position is identifiable, written to `$tmp/smooth.ppm` by:

  ```python
  import math
  import sys

  W, H = 2048, 1536
  rows = bytearray()
  for y in range(H):
      for x in range(W):
          r = int(127.5 + 127.5 * math.sin(x / 97.0))
          g = int(127.5 + 127.5 * math.sin(y / 71.0))
          b = int(127.5 + 127.5 * math.sin((x + y) / 53.0))
          rows += bytes((r, g, b))
  with open(sys.argv[1], "wb") as f:
      f.write(b"P6\n%d %d\n255\n" % (W, H))
      f.write(rows)
  ```

- **Tool:** libvips 8.19.0 (`conda:libvips`, with libjpeg-turbo 3.2.2 and
  libtiff 4.7.2) and Python 3.15.3, on macOS arm64, on 2026-12-22. A
  run on 2026-07-26 had written the same bytes, except the time
  `vips ppmsave` puts in a comment in each `.ppm` header.

- **Commands:** libvips subsamples chroma (4:2:0) below Q 90 and does not
  at or above it.

  | File | Command |
  | --- | --- |
  | `jpeg_tiff_ycbcr420.tif` | `vips tiffsave $tmp/smooth.ppm jpeg_tiff_ycbcr420.tif --tile --tile-width 256 --tile-height 256 --pyramid --compression jpeg --Q 75` |
  | `jpeg_tiff_ycbcr444.tif` | the same, to `jpeg_tiff_ycbcr444.tif`, with `--Q 95` |
  | `jpeg_tiff_libjpeg_ycbcr420_192_192_384_384.ppm` | `vips crop jpeg_tiff_ycbcr420.tif $tmp/crop.v 192 192 384 384`, then `vips ppmsave $tmp/crop.v` to the file |
  | `jpeg_tiff_libjpeg_ycbcr420_0_0_256_256.ppm` | the same, cropped at `0 0 256 256` |
  | `jpeg_tiff_libjpeg_ycbcr444_192_192_384_384.ppm` | `vips crop jpeg_tiff_ycbcr444.tif $tmp/crop.v 192 192 384 384`, then `vips ppmsave $tmp/crop.v` to the file |
  | `jpeg_tiff_libjpeg_ycbcr444_0_0_256_256.ppm` | the same, cropped at `0 0 256 256` |

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

## `jp2_lossless*`, `jp2_lossy*` and their `jp2_openjpeg_*`

Large tiled JPEG 2000 pyramids, and OpenJPEG's decodes of them. Read by
`crates/core/tests/jp2_vs_openjpeg.rs`.

- **Source:** a smooth square pattern, written with `N = 8192` to
  `$tmp/big.ppm` and with `N = 4096` to `$tmp/mid.ppm` by:

  ```python
  import sys

  import numpy as np

  N = 8192
  x = np.arange(N, dtype=np.float64)
  y = x[:, None]
  r = 127.5 + 127.5 * np.sin(x / 211.0)
  g = 127.5 + 127.5 * np.sin(y / 173.0)
  b = 127.5 + 127.5 * np.sin((x + y) / 101.0)
  img = np.empty((N, N, 3), dtype=np.uint8)
  img[..., 0] = np.broadcast_to(r, (N, N)).round()
  img[..., 1] = np.broadcast_to(g, (N, N)).round()
  img[..., 2] = b.round()
  with open(sys.argv[1], "wb") as f:
      f.write(b"P6\n%d %d\n255\n" % (N, N))
      f.write(img.tobytes())
  ```

- **Tool:** OpenJPEG 2.5.4 (`conda:openjpeg`), Python 3.15.3 and numpy
  2.5.5, on macOS arm64, on 2026-12-22. A run on 2026-07-26 had
  written the same bytes.

- **Commands:** `-d` takes full-resolution coordinates, and `-r 2` reduces
  by 2².

  | File | Command |
  | --- | --- |
  | `jp2_lossless.jp2` | `opj_compress -i $tmp/big.ppm -o jp2_lossless.jp2 -t 1024,1024 -n 6` |
  | `jp2_lossy.jp2` | `opj_compress -i $tmp/big.ppm -o jp2_lossy.jp2 -t 1024,1024 -n 6 -r 20 -I` |
  | `jp2_lossless4k.jp2` | `opj_compress -i $tmp/mid.ppm -o jp2_lossless4k.jp2 -t 1024,1024 -n 6` |
  | `jp2_openjpeg_lossless_region.ppm` | `opj_decompress -i jp2_lossless.jp2 -o jp2_openjpeg_lossless_region.ppm -d 3072,2560,3584,3072` |
  | `jp2_openjpeg_lossy_region.ppm` | `opj_decompress -i jp2_lossy.jp2 -o jp2_openjpeg_lossy_region.ppm -d 3072,2560,3584,3072` |
  | `jp2_openjpeg_lossless_r2.ppm` | `opj_decompress -i jp2_lossless.jp2 -o jp2_openjpeg_lossless_r2.ppm -r 2` |
  | `jp2_openjpeg_lossy_r2.ppm` | `opj_decompress -i jp2_lossy.jp2 -o jp2_openjpeg_lossy_r2.ppm -r 2` |
  | `jp2_openjpeg_lossless4k_region.ppm` | `opj_decompress -i jp2_lossless4k.jp2 -o jp2_openjpeg_lossless4k_region.ppm -d 1024,1024,1536,1536` |

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

## `rgb_pyramid.*`, `rgb_exact.jp2` and `rgb_plain.*`

One pattern in each source format.

- **Source:** a 1024×768 pattern in which every pixel encodes its own
  position, so that a test can assert an exact value anywhere, written to
  `$tmp/pattern.ppm` by:

  ```python
  import sys

  W, H = 1024, 768
  rows = bytearray()
  for y in range(H):
      for x in range(W):
          rows += bytes((x % 256, y % 256, ((x // 256) * 64 + (y // 256) * 32) % 256))
  with open(sys.argv[1], "wb") as f:
      f.write(b"P6\n%d %d\n255\n" % (W, H))
      f.write(rows)
  ```

- **Tool:** on 2026-07-26, OpenJPEG 2.5.4 for the two `.jp2` files,
  libvips 8.18.4 for the two `rgb_plain` files, and for
  `rgb_pyramid.tif` the newest libvips conda-forge served that day, whose
  version was not recorded. On 2026-12-22 libvips 8.19.0 and OpenJPEG
  2.5.4 wrote all five again, byte for byte.

- **Commands:** the 512 px tiles of `rgb_pyramid.jp2` do not divide 768,
  so its bottom row of tiles is partial: the common shape of a real scan,
  and the one that caught a wrong region decode upstream (frames-sg/j2k
  issue 62). The 256 px tiles of `rgb_exact.jp2` divide both sides, as the
  control. `rgb_plain.png` is a crop, not a resize, so its pixels stay
  exact.

  | File | Command |
  | --- | --- |
  | `rgb_pyramid.tif` | `vips tiffsave $tmp/pattern.ppm rgb_pyramid.tif --tile --tile-width 256 --tile-height 256 --pyramid --compression deflate` |
  | `rgb_pyramid.jp2` | `opj_compress -i $tmp/pattern.ppm -o rgb_pyramid.jp2 -t 512,512 -n 4` |
  | `rgb_exact.jp2` | `opj_compress -i $tmp/pattern.ppm -o rgb_exact.jp2 -t 256,256 -n 4` |
  | `rgb_plain.jpg` | `vips jpegsave $tmp/pattern.ppm rgb_plain.jpg --Q 92` |
  | `rgb_plain.png` | `vips crop $tmp/pattern.ppm $tmp/pattern_small.v 0 0 512 384`, then `vips pngsave $tmp/pattern_small.v rgb_plain.png` |

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

## `layout_*`

Masters of the TIFF, PNG and JPEG layouts no other fixture has. Those with a
twin are read by `crates/core/tests/codec_masters.rs`, and
`layout_lossless_planes.jpg` by `crates/core/src/codec/simple/tests.rs`.

- **Source:** `rgb_plain.png`, and for `layout_flat_twin.png` the picture
  `layout_gray_alpha.png` makes over white, rounded to nearest, written to
  `$tmp/over_white.pgm` by:

  ```python
  import sys

  N = 384
  rows = bytearray()
  for y in range(N):
      for x in range(N):
          gray, alpha = x % 256, y % 256
          rows.append((2 * (gray * alpha + 255 * (255 - alpha)) + 255) // 510)
  with open(sys.argv[1], "wb") as f:
      f.write(b"P5\n%d %d\n255\n" % (N, N))
      f.write(rows)
  ```

- **Tool:** libvips 8.19.0 (`conda:libvips`, with libtiff 4.7.2 for `tiffcp`
  and libjpeg-turbo 3.2.2 for `cjpeg`) and Python 3.15.3, on macOS arm64, on
  2026-12-25. A second run wrote the same bytes.

- **Commands:** each 16-bit sample is its 8-bit one times 256, plus 200, so
  that rounding it gives another value than its high byte. The 144 px tiles
  divide neither side of any level, and `tiffcp -B` writes big-endian.

  ```bash
  pyramid="--tile --tile-width 144 --tile-height 144 --pyramid --compression deflate"
  small="--compression 9 --filter all"

  vips linear rgb_plain.png $tmp/scaled.v 256 200
  vips cast $tmp/scaled.v $tmp/short.v ushort
  vips copy $tmp/short.v $tmp/wide.v --interpretation rgb16
  vips tiffsave $tmp/wide.v layout_rgb16.tif $pyramid
  vips pngsave $tmp/wide.v layout_rgb16.png $small

  vips extract_band $tmp/short.v $tmp/red.v 0
  vips copy $tmp/red.v $tmp/gray_wide.v --interpretation grey16
  vips tiffsave $tmp/gray_wide.v $tmp/gray_16.tif $pyramid
  tiffcp -B $tmp/gray_16.tif layout_gray16.tif
  vips extract_band rgb_plain.png $tmp/gray.v 0
  vips pngsave $tmp/gray.v layout_gray_twin.png $small

  vips tiffsave rgb_plain.png $tmp/chunky.tif $pyramid
  tiffcp -p separate -c zip:2 $tmp/chunky.tif layout_planar.tif
  tiffcp -8 -B $tmp/chunky.tif layout_bigtiff_be.tif
  vips tiffsave rgb_plain.png layout_bigtiff_le.tif $pyramid --bigtiff

  vips crop rgb_plain.png $tmp/part.v 0 0 64 48
  vips tiffsave $tmp/part.v layout_packbits.tif \
    --tile --tile-width 48 --tile-height 48 --pyramid --compression packbits

  vips extract_band rgb_plain.png $tmp/green.v 1
  vips tiffsave $tmp/green.v layout_lzw.tif \
    --tile --tile-width 144 --tile-height 144 --pyramid --compression lzw
  vips pngsave $tmp/green.v layout_lzw_twin.png $small

  vips rot rgb_plain.png $tmp/turned.v d90
  vips crop $tmp/turned.v $tmp/alpha_rgb.v 0 0 384 384
  vips extract_band $tmp/alpha_rgb.v $tmp/alpha.v 0
  vips crop $tmp/gray.v $tmp/square.v 0 0 384 384
  vips bandjoin "$tmp/square.v $tmp/alpha.v" $tmp/gray_alpha.v
  vips pngsave $tmp/gray_alpha.v layout_gray_alpha.png $small
  vips pngsave $tmp/over_white.pgm layout_flat_twin.png $small

  vips crop rgb_plain.png $tmp/corner.v 0 0 16 16
  vips pngsave $tmp/corner.v layout_palette.png --palette

  vips ppmsave $tmp/corner.v $tmp/corner.ppm
  printf '0: 1-0, 0, 0;\n1: 1-0, 0, 0;\n2: 1-0, 0, 0;\n' > $tmp/scans.txt
  cjpeg -rgb -lossless 1 -scans $tmp/scans.txt $tmp/corner.ppm \
    > layout_lossless_planes.jpg
  ```

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

## `jp2_gray.jp2`, `jp2_rgb16.jp2`, `jp2_subsampled.jp2` and `jp2_palette*`

Small JPEG 2000 masters of the other kinds in the design spec's matrix, and
OpenJPEG's decode of each, `jp2_openjpeg_*` of the same name. Read by
`crates/core/tests/jp2_vs_openjpeg.rs`, and the palette's by
`crates/core/tests/codec_masters.rs` and `crates/core/src/codec/jp2/tests.rs`.

- **Source:** 128×96 pixels of `rgb_plain.png`. The palette is not in order of
  brightness. It is put into `jp2_gray.jp2`, with its component mapping and an
  sRGB colour box, by:

  ```python
  import struct
  import sys

  entries = [(i * 73 % 256, 255 - i, i * 151 % 256) for i in range(256)]
  box = lambda kind, body: struct.pack(">I4s", 8 + len(body), kind) + body
  pclr = box(b"pclr", struct.pack(">HB3B", 256, 3, 7, 7, 7) + b"".join(map(bytes, entries)))
  cmap = box(b"cmap", b"".join(struct.pack(">HBB", 0, 1, column) for column in range(3)))
  colr = box(b"colr", struct.pack(">BBBI", 1, 0, 0, 16))
  data = open(sys.argv[1], "rb").read()
  start = data.index(b"jp2h") - 4
  (length,) = struct.unpack_from(">I", data, start)
  header = data[start + 8 : start + 8 + 22]
  with open(sys.argv[2], "wb") as f:
      f.write(data[:start] + box(b"jp2h", header + colr + pclr + cmap) + data[start + length :])
  ```

- **Tool:** libvips 8.19.0 (`conda:libvips`), OpenJPEG 2.5.4
  (`conda:openjpeg`) and Python 3.15.3, on macOS arm64, on 2026-12-25. A
  second run wrote the same bytes.

- **Commands:** `palette.py` is the script above. `jp2_subsampled.jp2` is
  Y′CbCr, its chroma halved on both sides.

  ```bash
  vips crop rgb_plain.png $tmp/small.v 200 100 128 96
  vips extract_band $tmp/small.v $tmp/index.v 0
  vips ppmsave $tmp/index.v $tmp/index.pgm
  opj_compress -i $tmp/index.pgm -o jp2_gray.jp2 -n 3

  vips linear $tmp/small.v $tmp/scaled.v 256 200
  vips cast $tmp/scaled.v $tmp/short.v ushort
  vips copy $tmp/short.v $tmp/wide.v --interpretation rgb16
  vips ppmsave $tmp/wide.v $tmp/wide.ppm
  opj_compress -i $tmp/wide.ppm -o jp2_rgb16.jp2 -n 3

  vips jp2ksave $tmp/small.v jp2_subsampled.jp2 --subsample-mode on --Q 90
  python3 palette.py jp2_gray.jp2 jp2_palette.jp2

  opj_decompress -i jp2_gray.jp2 -o jp2_openjpeg_gray.pgm
  opj_decompress -i jp2_rgb16.jp2 -o jp2_openjpeg_rgb16.ppm
  opj_decompress -i jp2_subsampled.jp2 -o jp2_openjpeg_subsampled.ppm
  opj_decompress -i jp2_palette.jp2 -o jp2_openjpeg_palette.ppm
  vips pngsave jp2_openjpeg_palette.ppm jp2_palette_twin.png \
    --compression 9 --filter all
  ```

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

## `jp2_half_sampled.jp2` and `jp2_*corner_*`

JPEG 2000 masters that do not lie at the reference grid's origin, or are
sampled at every second point of it, and OpenJPEG's decodes of them,
`jp2_openjpeg_*` of the same name, `*_r1.ppm` at half size and `*_r2.ppm` at a
quarter. Read by `crates/core/tests/jp2_vs_openjpeg.rs`, and the subsampled ones
by `crates/core/src/codec/jp2/tests.rs`.

- **Source:** crops of `rgb_plain.png`. For the `jp2_subsampled_*` one of them
  is written as Y′CbCr, its chroma halved on both sides, by:

  ```python
  import sys

  W, H = 256, 192
  data = open(sys.argv[1], "rb").read()[-W * H * 3 :]
  luma, blue, red = bytearray(), bytearray(), bytearray()
  for y in range(H):
      for x in range(W):
          r, g, b = data[(y * W + x) * 3 :][:3]
          luma.append((299 * r + 587 * g + 114 * b + 500) // 1000)
          if x % 2 == 0 and y % 2 == 0:
              cb = (-168736 * r - 331264 * g + 500000 * b + 500000) // 1000000
              cr = (500000 * r - 418688 * g - 81312 * b + 500000) // 1000000
              blue.append(min(255, 128 + cb))
              red.append(min(255, 128 + cr))
  with open(sys.argv[2], "wb") as f:
      f.write(luma + blue + red)
  ```

- **Tool:** libvips 8.19.0 (`conda:libvips`), OpenJPEG 2.5.4
  (`conda:openjpeg`) and Python 3.15.3, on macOS arm64, on 2026-12-25. A
  second run wrote the same bytes.

- **Commands:** `yuv.py` is the script above. `-s` samples every component
  alike, and `-d` is the image's corner on the grid. There is no golden for
  `jp2_subsampled_corner_1_1.jp2`, which is refused, nor for the reduced levels
  of `jp2_subsampled_corner_2_2.jp2`, which are not served: OpenJPEG gives the
  first row and part of the first column of such an image the wrong colour too.

  ```bash
  vips crop rgb_plain.png $tmp/small.v 200 100 128 96
  vips ppmsave $tmp/small.v $tmp/small.ppm
  opj_compress -i $tmp/small.ppm -o jp2_half_sampled.jp2 -s 2,2 -n 3

  vips crop rgb_plain.png $tmp/odd.v 100 60 255 191
  vips ppmsave $tmp/odd.v $tmp/odd.ppm
  opj_compress -i $tmp/odd.ppm -o jp2_corner_1_1.jp2 -d 1,1 -n 3

  vips crop rgb_plain.png $tmp/even.v 100 60 256 192
  vips ppmsave $tmp/even.v $tmp/even.ppm
  opj_compress -i $tmp/even.ppm -o jp2_corner_5_7.jp2 -d 5,7 -n 4

  python3 yuv.py $tmp/even.ppm $tmp/even.yuv
  for corner in 1 2 8; do
    opj_compress -i $tmp/even.yuv \
      -o jp2_subsampled_corner_${corner}_$corner.jp2 \
      -F 256,192,3,8,u@1x1:2x2:2x2 -d $corner,$corner -n 3
  done

  for name in half_sampled corner_1_1 corner_5_7 subsampled_corner_8_8; do
    opj_decompress -i jp2_$name.jp2 -o jp2_openjpeg_$name.ppm
    opj_decompress -i jp2_$name.jp2 -o jp2_openjpeg_${name}_r1.ppm -r 1
  done
  opj_decompress -i jp2_subsampled_corner_2_2.jp2 \
    -o jp2_openjpeg_subsampled_corner_2_2.ppm
  opj_decompress -i jp2_subsampled_corner_8_8.jp2 \
    -o jp2_openjpeg_subsampled_corner_8_8_r2.ppm -r 2
  ```

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

## `rgb_rotated_*.png`

Expected outputs of the rotation sampler. Read by
`crates/core/tests/rotation.rs`.

- **Source:** `rgb_pyramid.tif`.

- **Tool:** this server, on 2026-12-25, when the sampler's arithmetic
  became whole numbers
  ([issue 310](https://github.com/monumental-archive/iiif-server/issues/310)):
  each file is its response, saved as served.

- **Requests:**

  | File | Request |
  | --- | --- |
  | `rgb_rotated_33.png` | `200,150,120,150/max/33/default.png` |
  | `rgb_rotated_200_25.png` | `200,150,120,150/max/200.25/default.png` |
  | `rgb_rotated_45.png` | `200,150,120,150/max/45/default.png` |

- **Licence:** this repository's own.

## `bomb_declared_512x16777335.png`

A 68-byte PNG whose header declares 512×16777335 pixels.

- **Source:** an input `cargo fuzz` found on 2026-07-26, committed as
  found.

- **Licence:** this repository's own.

## `rgb_progressive.jpg`

A 512×384 progressive JPEG. Read by `crates/core/src/codec/simple/tests.rs`.

- **Source:** `rgb_plain.png`.

- **Tool:** libvips 8.19.0 (`conda:libvips`), on macOS arm64, on 2026-12-25.

- **Command,** from this directory:

  ```bash
  vips jpegsave rgb_plain.png rgb_progressive.jpg --interlace
  ```

- **Licence:** this repository's own.

## `cut_rgb.png` and `cut_lossless_gray.jpg`

Masters whose header is whole and whose image data is cut off: a 512×384 PNG,
and a 16×16 lossless JPEG that ends where its data would start. Read by
`crates/core/src/codec/simple/tests.rs` and
`crates/server/tests/http_semantics.rs`.

- **Source:** `rgb_plain.png`, and the bytes below.

- **Commands,** in bash, from this directory:

  ```bash
  head -c 1000 rgb_plain.png > cut_rgb.png
  {
    printf '\xff\xd8\xff\xc4\x00\x15\x00\x01\x01'
    head -c 15 /dev/zero
    printf '\x01\xff\xc3\x00\x0b\x08\x00\x10\x00\x10\x01\x01\x11\x00'
    printf '\xff\xda\x00\x08\x01\x01\x00\x01\x00\x00'
  } > cut_lossless_gray.jpg
  ```

- **Licence:** this repository's own.

## What a refused master is told to run

No fixture: a record that each command the server prints was run, on
2026-12-25, with libvips 8.19.0 (`conda:libvips`), on a master of the kind it
was printed for. Each copy opened, and one pixel of it was looked at: it was the
one expected, or near it where the master is lossy or has few levels. The
masters were made from `rgb_plain.png` with `vips`, `tiffcp`, `tiffmedian` and
`cjpeg`; an extra sample of no stated meaning is an alpha whose `ExtraSamples`
was then set to 0. The last command of each row is
`vips tiffsave <the step before> out.tif --tile --pyramid`.

| Refused master | Steps printed before it |
| --- | --- |
| TIFF, untiled: RGB, YCbCr in JPEG strips, 8-bit palette | none |
| TIFF of 1, 2 or 4 bits, and 1-bit with 0 as white | none |
| TIFF compressed with WebP, Zstandard or JPEG 2000 | none |
| CMYK, 8-bit and 16-bit | `vips colourspace in.tif colourspace.v srgb` |
| Lab, 16-bit and float | the same |
| RGB with alpha, gray with alpha | `vips flatten in.tif flatten.v --background 255` |
| the same two at 16 bits | the same, with `--background 65535` |
| CMYK with alpha, Lab with alpha | `vips colourspace` as above, then `vips flatten colourspace.v flatten.v --background 255` |
| RGB with an extra sample, stored with a predictor, 8-bit and 16-bit; the same untiled | `vips extract_band in.tif extract_band.v 0 --n 3` |
| RGB with an extra sample, compressed with LZW | the same |
| gray with an extra sample | the same, with `--n 1` |
| RGB with alpha and an extra sample | `vips extract_band`, with `--n 4`, then `vips flatten` with 255 |
| CMYK with alpha and an extra sample | `vips extract_band`, with `--n 5`, then `vips colourspace` and `vips flatten` with 255 |
| JPEG, lossless, a scan to each colour; GIF | none: these are sRGB already |

Four kinds are told to be made 8-bit gray or sRGB first, and the command alone
leaves them refused, as their message says: float and signed RGB TIFF, planar
CMYK TIFF, and WebP with alpha. Each opened once that was done: the signed one by
`vips colourspace … srgb`, the planar one by that after
`tiffcp -m 0 -p contig`, and the last by `vips flatten`. The float one held 0 to
255, which it does not say: `vips cast … uchar` was right for it, and
`vips colourspace` gave another colour. A JP2 with a palette
(`jp2_palette.jp2`) opened after the command its advice gives.

vips reads no tile as large as the server's limit, so a master with one is told
to cut its tiles first: `tiffcp -m 0 -t -w 256 -l 256`. That was run, and the
command after it, on 100×3000 RGB in tiles of 32768×3008, whose copy equalled
its source, and on 16500×16400 planar RGB in tiles of 16400×16400, its planes
then joined as its message says. `-m 0` lifts the 256 MiB `tiffcp` allows itself.

A JP2 whose first row or column comes before a subsampled component's first
sample (`jp2_subsampled_corner_1_1.jp2`) is told to go through OpenJPEG 2.5.4
first, `opj_decompress -i in.jp2 -o plain.ppm`, because `vips` refuses it:
"components differ in geometry". The copy `vips tiffsave plain.ppm out.tif
--tile --pyramid` then makes opened, and a pixel inside it was right. Its first
row, and every other pixel of its first column, have the wrong colour that
OpenJPEG gives them, as the message says. The advice on a large master whose
reduced levels alone are so gives the same two commands.

A plain JPEG whose image data ends early is told something else: to be copied
again from its source, and only if its picture has been looked at and is whole,
to be written anew by `jpegtran -copy all in.jpg > out.jpg`. That was run on
2026-12-25 with libjpeg-turbo 3.2.0's `jpegtran`, on `rgb_plain.jpg` and
`rgb_progressive.jpg`. Each time it said "Premature end of JPEG file", exited
with 2 and wrote a file that `check` accepts:

| File given | What was written |
| --- | --- |
| `rgb_plain.jpg` without its end marker | the whole file, byte for byte |
| `rgb_progressive.jpg` without its end marker | a baseline file with the same pixels |
| either, cut to half its bytes | a file that looks whole, with wrong pixels |

Neither the command nor its exit status tells a cut file from a whole one, which
is why the message puts its condition first.
