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

One pattern in each source format. The WebP, the BMP and the PPM hold every
sample of `rgb_plain.png`, and the GIF is no more than 27 of 255 from it, which
its palette costs.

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
  2.5.4 wrote all five again, byte for byte. libvips 8.19.0
  (`conda:libvips`) wrote the last four on 2026-12-31, on macOS arm64. A
  second run wrote the same bytes, except the time that `vips ppmsave` puts
  in a comment in the header of `rgb_plain.ppm`.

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
  | `rgb_plain.gif` | `vips gifsave rgb_plain.png rgb_plain.gif` |
  | `rgb_plain.webp` | `vips webpsave rgb_plain.png rgb_plain.webp --lossless` |
  | `rgb_plain.bmp` | `vips magicksave rgb_plain.png rgb_plain.bmp --format bmp` |
  | `rgb_plain.ppm` | `vips ppmsave rgb_plain.png rgb_plain.ppm` |

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

## `tiff_p3.tif` and `tiff_cmyk.tif`

`rgb_plain.png` as a pyramid in the colours of another device: 16-bit RGB in
Display P3, and 8-bit CMYK. Two cases of [speed.toml](../../speed.toml) time a
tile of each, whose colours the server converts.

- **Tool:** libvips 8.19.0 (`conda:libvips`), once, on 2026-12-31. The lengths
  are those of an earlier run, on 2026-12-26: 416,804 and 2,100,648 bytes.

- **Commands:**

  ```bash
  vips icc_export rgb_plain.png \
    'tiff_p3.tif[tile,tile_width=256,tile_height=256,pyramid,compression=deflate]' \
    --output-profile p3 --depth 16
  vips icc_export rgb_plain.png \
    'tiff_cmyk.tif[tile,tile_width=256,tile_height=256,pyramid,compression=deflate]' \
    --output-profile cmyk
  ```

- **Licence:** the picture is this repository's own. Each file holds, in each of
  its two directories, a colour profile that libvips carries and that is
  another's work:

  | file | the profile's description | its copyright tag |
  | --- | --- | --- |
  | `tiff_p3.tif` | `sP3C` | `CC0` |
  | `tiff_cmyk.tif` | `Chemical proof` | `Created by Graeme W. Gill. Released into the public domain. No Warranty, Use at your own risk.` |

  [REUSE.toml](../../REUSE.toml) says so of each.

## `rgb_plain.jxl` and `fuzz/corpus/master_jxl/lossy_rgb.jxl`

A lossless JPEG XL, and a lossy one. The fuzz target `master_jxl` reads both,
and `crates/core/tests/pixel_props.rs` and `speed.toml` the first.

- **Source:** `rgb_plain.png`.

- **Tool:** libvips 8.19.0 (`conda:libvips`), on macOS arm64, on 2026-12-31. A
  second run wrote the same bytes.

- **Commands:**

  ```bash
  vips jxlsave rgb_plain.png rgb_plain.jxl --lossless
  vips crop rgb_plain.png $tmp/small.v 200 100 128 96
  vips jxlsave $tmp/small.v ../../fuzz/corpus/master_jxl/lossy_rgb.jxl
  ```

- **Licence:** this repository's own, as their source is.

## `two_pages.tif`

A TIFF of two pages, each a pyramid with two reduced levels: 384×256 in
RGB, and 256×320 in gray. Its pages are images 0 and 3 of its six.
libvips writes a file of several pages with their levels apart from the
chain of images, so each page is written by itself and libtiff joins the
two.

- **Source:** `rgb_plain.png`, above.

- **Tool:** libvips 8.19.0 and the `tiffcp` that comes with it
  (`conda:libvips`), on macOS arm64, on 2026-12-31. A second run of
  `tiffcp` wrote the same bytes.

- **Commands:**

  ```bash
  vips crop rgb_plain.png $tmp/colour.v 0 0 384 256
  vips crop rgb_plain.png $tmp/corner.v 200 60 256 320
  vips extract_band $tmp/corner.v $tmp/gray.v 1
  for page in colour gray; do
    vips tiffsave $tmp/$page.v $tmp/$page.tif --tile --tile-width 128 \
      --tile-height 128 --pyramid --compression deflate
  done
  tiffcp $tmp/colour.tif $tmp/gray.tif two_pages.tif
  ```

- **Licence:** this repository's own: the pattern is its own code's
  output, and the file holds nothing else.

## `thin_gdal_pyramid.tif` and `thin_gdal_pyramid_levels.png`

A picture one pixel high with the overviews GDAL gives it, 3000×1, 1500×1 and
750×1, and libvips' decode of the three side by side. Both are read by
`crates/core/tests/codec_masters.rs`, and the pyramid by
`crates/core/tests/pixel_props.rs`, `crates/server/tests/http_semantics.rs` and
the fuzz target `master_tiff`.
`vips tiffsave --pyramid` writes one level for such a picture.

- **Source:** the first row of the pattern above, 3000 pixels of it, written to
  `$tmp/thin.ppm` by:

  ```python
  import sys

  W = 3000
  row = bytearray()
  for x in range(W):
      row += bytes((x % 256, 0, (x // 256) * 64 % 256))
  with open(sys.argv[1], "wb") as f:
      f.write(b"P6\n%d 1\n255\n" % W)
      f.write(row)
  ```

- **Tool:** GDAL 3.13.4 (`conda:libgdal-core`), which is not pinned here,
  libvips 8.19.0 (`conda:libvips`) and Python 3.15.3, on macOS arm64, on
  2026-12-26. A second run wrote the same bytes.

- **Commands:**

  ```bash
  vips tiffsave $tmp/thin.ppm thin_gdal_pyramid.tif \
    --tile --tile-width 256 --tile-height 256 --compression deflate
  gdaladdo -r average thin_gdal_pyramid.tif 2 4
  vips join "thin_gdal_pyramid.tif[page=0]" "thin_gdal_pyramid.tif[page=1]" \
    $tmp/two.v horizontal
  vips join $tmp/two.v "thin_gdal_pyramid.tif[page=2]" \
    thin_gdal_pyramid_levels.png horizontal
  ```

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

## `layout_strips.tif` and the TIFF layouts beside it

TIFF masters that are untiled, of 1-bit samples, with alpha or in WebP tiles:
`layout_strips.tif`, `layout_fax.tif`, `layout_bits_white.tif` and its twin
`layout_bits_twin.png`, `layout_*_alpha.tif`, `layout_*_multiplied.tif` and
`layout_webp.tif`. Read by `crates/core/tests/codec_masters.rs` and
`crates/core/tests/pixel_props.rs`.

- **Source:** `rgb_plain.png` and `layout_gray_alpha.png`. The alpha of an RGB
  one runs down the picture where a colour runs across it, so each value of the
  one meets each of the other.

- **Tool:** libvips 8.19.0 (`conda:libvips`, with libtiff 4.7.2), on macOS
  arm64, on 2026-12-31. A second run wrote the same bytes.

- **Commands:** `tiffsave` predicts the samples it compresses with LZW or
  deflate unless it is told not to.

  ```bash
  tiles="--tile --tile-width 144 --tile-height 144"

  vips tiffsave rgb_plain.png layout_strips.tif --compression deflate

  vips extract_band rgb_plain.png $tmp/red.v 0
  vips crop $tmp/red.v $tmp/part_red.v 0 0 250 190
  vips relational_const $tmp/part_red.v $tmp/bits.v more 100
  vips tiffsave $tmp/bits.v layout_fax.tif $tiles --compression ccittfax4 --bitdepth 1
  vips tiffsave $tmp/bits.v layout_bits_white.tif \
    --compression none --bitdepth 1 --miniswhite
  vips pngsave $tmp/bits.v layout_bits_twin.png --compression 9 --filter all

  vips rot rgb_plain.png $tmp/turned.v d90
  vips crop $tmp/turned.v $tmp/alpha_rgb.v 0 0 384 384
  vips extract_band $tmp/alpha_rgb.v $tmp/alpha.v 0
  vips crop rgb_plain.png $tmp/square_rgb.v 0 0 384 384
  vips bandjoin "$tmp/square_rgb.v $tmp/alpha.v" $tmp/rgb_alpha.v
  vips tiffsave $tmp/rgb_alpha.v layout_rgb_alpha.tif $tiles --compression lzw
  vips tiffsave $tmp/rgb_alpha.v layout_rgb_multiplied.tif \
    $tiles --compression deflate --premultiply
  vips tiffsave layout_gray_alpha.png layout_gray_alpha.tif --compression deflate

  vips tiffsave rgb_plain.png layout_webp.tif $tiles --compression webp --lossless

  vips crop $tmp/rgb_alpha.v $tmp/four.v 40 30 160 130
  vips crop $tmp/turned.v $tmp/five.v 60 50 160 130
  vips extract_band $tmp/five.v $tmp/last.v 1
  vips bandjoin "$tmp/four.v $tmp/last.v" $tmp/five_bands.v
  vips copy $tmp/five_bands.v $tmp/inks.v --interpretation cmyk
  vips tiffsave $tmp/inks.v layout_cmyk_alpha.tif --compression deflate

  vips crop layout_rgb_alpha.tif $tmp/rgb.v 0 0 256 200
  vips extract_band $tmp/rgb.v $tmp/colour.v 0
  vips extract_band $tmp/rgb.v $tmp/covering.v 3
  vips bandjoin "$tmp/colour.v $tmp/covering.v" $tmp/two.v
  vips copy $tmp/two.v $tmp/gray.v --interpretation b-w
  for kind in rgb gray; do
    vips tiffsave $tmp/$kind.v $tmp/alpha.tif --compression none
    vips tiffsave $tmp/$kind.v $tmp/multiplied.tif \
      --compression none --premultiply
    for alpha in alpha multiplied; do
      tiffcp -s -r 64 -c jpeg:r:90 $tmp/$alpha.tif \
        layout_jpeg_${kind}_$alpha.tif
    done
  done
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

## `jp2_33_layers.jp2`

A JPEG 2000 master of 33 quality layers, the last of them lossless. Read by
`crates/core/tests/jp2_vs_openjpeg.rs`, which has OpenJPEG decode it as the
test runs, so it has no golden.

- **Source:** 256×192 pixels of `rgb_plain.png`.

- **Tool:** libvips 8.19.0 (`conda:libvips`) and OpenJPEG 2.5.4
  (`conda:openjpeg`), on macOS arm64, on 2026-12-26. A second run wrote the
  same bytes.

- **Commands:** each rate of `-r` is a layer, from 33 to 1.

  ```bash
  vips crop rgb_plain.png $tmp/even.v 100 60 256 192
  vips ppmsave $tmp/even.v $tmp/even.ppm
  opj_compress -i $tmp/even.ppm -o jp2_33_layers.jp2 \
    -r "$(seq -s , 33 -1 1 | sed 's/,$//')"
  ```

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

## `j2k_lossless.j2c` and `htj2k_lossless.*`

JPEG 2000 masters of the kinds that are no JP2: a bare codestream in the classic
block coding, one in HTJ2K's, and the second in the boxes of a JPH file. Each is
1024×768, lossless, in 256 px tiles and at four resolution levels. Read by
`crates/core/tests/jp2_vs_openjpeg.rs`, which has OpenJPEG decode them as the
test runs, so they have no golden, by `crates/core/tests/pixel_props.rs` and by
`crates/harness/src/vote.rs`, and timed by the cases of `speed.toml`.

- **Source:** the full size of `rgb_pyramid.tif`. The pinned `ojph_compress`
  writes no boxes, so the JPH file is made of the codestream, with an sRGB
  colour box, by:

  ```python
  import struct
  import sys

  box = lambda kind, body: struct.pack(">I4s", 8 + len(body), kind) + body
  codestream = open(sys.argv[1], "rb").read()
  # The size of the image, which starts at the grid's origin, is in its first segment.
  width, height = struct.unpack_from(">II", codestream, 8)
  ihdr = box(b"ihdr", struct.pack(">IIH4B", height, width, 3, 7, 7, 0, 0))
  colr = box(b"colr", struct.pack(">BBBI", 1, 0, 0, 16))
  with open(sys.argv[2], "wb") as f:
      f.write(box(b"jP  ", b"\r\n\x87\n"))
      f.write(box(b"ftyp", b"jph " + struct.pack(">I", 0) + b"jph "))
      f.write(box(b"jp2h", ihdr + colr))
      f.write(box(b"jp2c", codestream))
  ```

- **Tool:** libvips 8.19.0 (`conda:libvips`), OpenJPEG 2.5.4
  (`conda:openjpeg`), OpenJPH 0.33.0 (`conda:openjph`) and Python 3.15.3, on
  macOS arm64, on 2026-12-30. A second run wrote the same bytes.

- **Commands,** from this directory, the script above being `jph.py`:

  ```bash
  vips ppmsave rgb_pyramid.tif $tmp/pattern.ppm
  opj_compress -i $tmp/pattern.ppm -o j2k_lossless.j2c -t 256,256 -n 4
  ojph_compress -i $tmp/pattern.ppm -o htj2k_lossless.jhc \
    -reversible true -num_decomps 3 -tile_size "{256,256}"
  python3 jph.py htj2k_lossless.jhc htj2k_lossless.jph
  ```

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

## `fuzz/corpus/master_jpeg2000/empty_tiles_1024_thumbnail.j2c`

A JPEG 2000 codestream of 130 bytes that declares 65536×32768 pixels in
empty tiles: a hostile input and no master, so it is a seed of the fuzz
corpus and not a file of this directory. It is another project's work.
Read by `crates/server/tests/http_semantics.rs`.

- **Source:** `crates/j2k/fuzz/corpus/decode_fuzz/empty_tiles_1024_thumbnail.j2c`
  in [frames-sg/j2k](https://github.com/frames-sg/j2k) at commit
  `6781a8857231c6a509b2a99ccedbfb3fadc1829c`, copied as it is, SHA-256
  `f093bc29ebc5babcbe08bf7d6680fa5ab2e5829dc1c040fd93303c5357c1c873`.

- **Licence:** MIT or Apache-2.0, at the user's choice, as the `LICENSE` of
  the source repository says. The copyright line is the one in its
  `LICENSE-MIT`, of which [MIT.txt](../../LICENSES/MIT.txt) is a copy.

## `fuzz/corpus/master_jpeg2000/one_tile_65536x32768.j2c`

A JPEG 2000 codestream of 130 bytes that declares 65536×32768 pixels in
one empty tile. No tile is missing, so it opens, and the fuzz target
`master_jpeg2000` decodes it. It is another project's work, changed.

- **Source:** `empty_tiles_1024_thumbnail.j2c`, of the section above, with
  bytes 24 to 31, the sides of a tile, set to bytes 8 to 15, the sides of
  the picture. SHA-256
  `20d13c17540cd9f96bd2afc1d64d5e666c4201a900ccbaecacad9620bdd51686`.

- **Licence:** that file's, MIT or Apache-2.0.

## `fuzz/corpus/master_*/request_*_turned_*`

A TIFF, a JPEG and a PNG of 50×38 pixels that state the orientation their
names end with, each followed by the eight bytes of its request. Read by the
fuzz targets `master_tiff`, `master_jpeg` and `master_png`, by
`mise run audit:decoders` and by the tests of `crates/harness/src/vote.rs`.

- **Source:** `rgb_plain.png`.

- **Tool:** libvips 8.19.0 (`conda:libvips`), on 2026-12-31.

- **Commands:**

  ```bash
  vips thumbnail rgb_plain.png $tmp/small.png 50 --height 38
  vips copy $tmp/small.png "$tmp/plain.png[keep=none]"
  vips copy $tmp/small.png "$tmp/plain.jpg[keep=none]"
  tiles=tile,tile_width=16,tile_height=16,pyramid,compression=deflate
  vips copy $tmp/small.png "$tmp/plain.tif[keep=none,$tiles]"
  ```

- **The orientation:** the TIFF's first directory is written again at the end
  of the file with tag 274 in it. The other two are given an EXIF block that
  holds that tag alone: the JPEG as its first segment, and the PNG as an
  `eXIf` chunk after `IHDR`.

- **Licence:** this repository's own.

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

## `jpeg_answer_rgb.jpg` and `jpeg_answer_gray.jpg`

A colour and a gray JPEG answer, which every platform must give byte for
byte: an answer has one strong `ETag`, whatever machine made it. Read by
`crates/core/tests/output_formats.rs`.

- **Source:** `rgb_pyramid.tif`.

- **Tool:** this server, on macOS arm64, on 2026-12-30: each file is its
  response, saved as served.

- **Requests:**

  | File | Request |
  | --- | --- |
  | `jpeg_answer_rgb.jpg` | `203,205,123,117/max/0/default.jpg` |
  | `jpeg_answer_gray.jpg` | `203,205,123,117/max/0/gray.jpg` |

- **Licence:** this repository's own.

## `bomb_declared_512x16777335.png`

A 68-byte PNG whose header declares 512×16777335 pixels.

- **Source:** an input `cargo fuzz` found on 2026-07-26, committed as
  found.

- **Licence:** this repository's own.

## `jp2_mapping_alone.jp2`

A 1,492-byte JP2 whose header holds a component-mapping box and no palette. It
is `jp2_palette.jp2` with the type of its palette box and a few other bytes
changed. Read by `crates/core/src/codec/tests.rs`.

- **Source:** an input `cargo fuzz` found, committed as found on 2026-12-26:
  `fuzz/corpus/master_open/003ba8af57a3195fcdd135df1d2982ac31750941` on the
  `fuzz-corpus` branch.

- **Licence:** this repository's own.

## `rgb_progressive.jpg`

A 512×384 progressive JPEG. Read by `crates/core/src/codec/simple/tests.rs` and
`crates/harness/src/vote.rs`.

- **Source:** `rgb_plain.png`.

- **Tool:** libvips 8.19.0 (`conda:libvips`), on macOS arm64, on 2026-12-25.

- **Command,** from this directory:

  ```bash
  vips jpegsave rgb_plain.png rgb_progressive.jpg --interlace
  ```

- **Licence:** this repository's own.

## `rgb_arithmetic*`

A 512×384 JPEG in arithmetic coding, sequential with its chroma at full size and
progressive with it at half, and libjpeg's decode of each. Read by
`crates/core/tests/jpeg_tiff_vs_libjpeg.rs`, and the JPEGs also by
`crates/core/src/codec/simple/tests.rs`, `crates/core/tests/pixel_props.rs`,
`crates/harness/src/vote.rs` and `crates/server/src/cli.rs`.

- **Source:** `rgb_plain.png`.

- **Tool:** libvips 8.19.0 (`conda:libvips`, with libjpeg-turbo 3.2.2 for
  `cjpeg` and `djpeg`), on macOS arm64, on 2026-12-30. A second run wrote the
  same bytes.

- **Commands,** from this directory:

  ```bash
  vips ppmsave rgb_plain.png $tmp/plain.ppm
  cjpeg -quality 92 -sample 1x1 -arithmetic $tmp/plain.ppm \
    > rgb_arithmetic.jpg
  cjpeg -quality 92 -progressive -arithmetic $tmp/plain.ppm \
    > rgb_arithmetic_progressive.jpg
  djpeg rgb_arithmetic.jpg > rgb_arithmetic_libjpeg.ppm
  djpeg rgb_arithmetic_progressive.jpg \
    > rgb_arithmetic_progressive_libjpeg.ppm
  ```

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

## `gray_plain.jpg`, `gray_progressive.jpg` and `gray_libjpeg.pgm`

A 203×149 JPEG of one component, baseline and progressive, and libjpeg's decode
of it, which is the same for both. Neither side is a multiple of 8, so the last
blocks are cut. Read by `crates/core/tests/codec_masters.rs`, and the baseline
one also by `crates/core/src/codec/tests.rs`, `crates/harness/src/vote.rs` and
`crates/server/tests/http_semantics.rs`.

- **Source:** the first channel of the crop of `rgb_plain.png` where four of its
  pattern's blocks meet.

- **Tool:** libvips 8.19.0 (`conda:libvips`, with libjpeg-turbo 3.2.2 for
  `djpeg`), on macOS arm64, on 2026-12-26. A second run wrote the same bytes.

- **Commands,** from this directory:

  ```bash
  vips crop rgb_plain.png $tmp/part.v 224 232 203 149
  vips extract_band $tmp/part.v $tmp/gray.v 0
  vips jpegsave $tmp/gray.v gray_plain.jpg --Q 92
  vips jpegsave $tmp/gray.v gray_progressive.jpg --Q 92 --interlace
  djpeg gray_plain.jpg > gray_libjpeg.pgm
  djpeg gray_progressive.jpg | cmp - gray_libjpeg.pgm
  ```

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

## `gray_lossless_arithmetic.jpg` and `rgb_lossless_arithmetic.jpg`

A 384×384 lossless JPEG of one component and a 128×96 one of RGB, which an Adobe
segment says it is, both in arithmetic coding. libjpeg-turbo and libvips read
neither. Read by `crates/core/tests/codec_masters.rs`, which holds each to its
source at every sample, and by `crates/core/src/codec/simple/tests.rs`.

- **Source:** `layout_flat_twin.png` and `jp2_openjpeg_subsampled.ppm`.

- **Tool:** the reference software of ISO/IEC 10918, `jpeg`, built from its source
  at release 1.70, commit `c719010` of <https://github.com/thorfdbg/libjpeg>,
  with `./configure && make final`; and libvips 8.19.0 (`conda:libvips`), on
  macOS arm64, on 2026-12-31. A second run wrote the same bytes. From release
  1.71 on its encoder stops on a lossless file with "DQT marker missing", while
  every release reads one.

- **Commands,** from this directory:

  ```bash
  vips copy layout_flat_twin.png $tmp/flat.pgm
  jpeg -p -a -c $tmp/flat.pgm gray_lossless_arithmetic.jpg
  jpeg -p -a -c jp2_openjpeg_subsampled.ppm rgb_lossless_arithmetic.jpg
  ```

- **Licence:** this repository's own: the pictures are, and the files hold
  nothing else.

## `gray_12_bit.jpg` and `gray_hierarchical.jpg`

Two 128×96 JPEGs of kinds that are refused: a sequential one of 12 bits a sample,
and a hierarchical one, whose first frame is of half the size. Read by
`crates/core/src/codec/simple/tests.rs`.

- **Source:** `jp2_openjpeg_gray.pgm`.

- **Tool:** the `jpeg` of `gray_lossless_arithmetic.jpg`, above, and Python
  3.15.3, on macOS arm64, on 2026-12-31. A second run wrote the same bytes.

- **Commands,** from this directory. The first makes each sample of 12 bits, 16
  times what it was:

  ```bash
  python3 -c '
  import sys
  words, samples = sys.stdin.buffer.read().split(b"\n255\n", 1)
  deep = b"".join((16 * s).to_bytes(2, "big") for s in samples)
  sys.stdout.buffer.write(words + b"\n4095\n" + deep)
  ' < jp2_openjpeg_gray.pgm > $tmp/deep.pgm
  jpeg -h -q 90 $tmp/deep.pgm gray_12_bit.jpg
  jpeg -h -q 90 -y 1 jp2_openjpeg_gray.pgm gray_hierarchical.jpg
  ```

- **Licence:** this repository's own: the pictures are, and the files hold
  nothing else.

## `jpeg_tiff_arithmetic*` and `jpeg_tiff_libvips_arithmetic*`

A TIFF whose one 512×384 tile is a JPEG in arithmetic coding, sequential and
progressive, and libvips's decode of each. Read by
`crates/core/tests/jpeg_tiff_vs_libjpeg.rs`, and the TIFFs also by
`crates/core/src/codec/tests.rs`.

- **Source:** `rgb_arithmetic.jpg` and `rgb_arithmetic_progressive.jpg`, each
  put into a TIFF as it is by `tile.py`, whose last argument is how many times
  the chroma is subsampled across and down:

  ```python
  import struct
  import sys

  jpeg = open(sys.argv[1], "rb").read()
  sampling = int(sys.argv[3])
  W, H, start = 512, 384, 8 + len(jpeg) + len(jpeg) % 2
  entries = [
      (256, 3, 1, W),
      (257, 3, 1, H),
      (258, 3, 3, start + 2 + 12 * 12 + 4),
      (259, 3, 1, 7),
      (262, 3, 1, 6),
      (277, 3, 1, 3),
      (284, 3, 1, 1),
      (322, 3, 1, W),
      (323, 3, 1, H),
      (324, 4, 1, 8),
      (325, 4, 1, len(jpeg)),
      (530, 3, 2, sampling | sampling << 16),
  ]
  with open(sys.argv[2], "wb") as f:
      f.write(struct.pack("<2sHI", b"II", 42, start))
      f.write(jpeg.ljust(start - 8, b"\0"))
      f.write(struct.pack("<H", len(entries)))
      for entry in entries:
          f.write(struct.pack("<HHII", *entry))
      f.write(struct.pack("<I3H", 0, 8, 8, 8))
  ```

- **Tool:** Python 3.15.3 and libvips 8.19.0 (`conda:libvips`, with
  libjpeg-turbo 3.2.2 and libtiff 4.7.2), on macOS arm64, on 2026-12-31. A
  second run of the script wrote the same bytes.

- **Commands,** from this directory. `vips ppmsave` puts the time in a comment
  of the header, and the samples are the same each time.

  ```bash
  python3 tile.py rgb_arithmetic.jpg jpeg_tiff_arithmetic.tif 1
  python3 tile.py rgb_arithmetic_progressive.jpg \
    jpeg_tiff_arithmetic_progressive.tif 2
  vips ppmsave jpeg_tiff_arithmetic.tif jpeg_tiff_libvips_arithmetic.ppm
  vips ppmsave jpeg_tiff_arithmetic_progressive.tif \
    jpeg_tiff_libvips_arithmetic_progressive.ppm
  ```

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

## `jpeg_tiff_progressive.tif`, `jpeg_tiff_lossless_*` and their goldens

TIFFs of one tile, which is a JPEG that is not baseline, and libvips's decode of
each, `jpeg_tiff_libvips_*`: a 512×384 one that is progressive, with its chroma
at half, and 64×48 ones that are lossless, gray and RGB. Nothing in the JPEG of
the RGB one says what its three components are, and the TIFF's own tag does. Read
by `crates/core/tests/jpeg_tiff_vs_libjpeg.rs`, and the TIFFs also by
`crates/harness/src/vote.rs`.

- **Source:** `rgb_progressive.jpg`, the first channel of `lossless_rgb.jpg`,
  and `lossless_unmarked.jpg`, each put into a TIFF as it is by `one_tile.py`,
  whose last argument is the number of the TIFF's colour model:

  ```python
  import struct
  import sys

  jpeg = open(sys.argv[1], "rb").read()
  model = int(sys.argv[3])
  frame = max(jpeg.find(b"\xff\xc2"), jpeg.find(b"\xff\xc3"))
  H, W, N, _, sampling = struct.unpack(">HHBBB", jpeg[frame + 5 : frame + 12])
  start = 8 + len(jpeg) + len(jpeg) % 2
  entries = [
      (256, 3, 1, W),
      (257, 3, 1, H),
      (258, 3, N, 8),
      (259, 3, 1, 7),
      (262, 3, 1, model),
      (277, 3, 1, N),
      (284, 3, 1, 1),
      (322, 3, 1, W),
      (323, 3, 1, H),
      (324, 4, 1, 8),
      (325, 4, 1, len(jpeg)),
  ]
  if model == 6:
      entries.append((530, 3, 2, sampling >> 4 | (sampling & 15) << 16))
  if N == 3:
      entries[2] = (258, 3, N, start + 2 + 12 * len(entries) + 4)
  with open(sys.argv[2], "wb") as f:
      f.write(struct.pack("<2sHI", b"II", 42, start))
      f.write(jpeg.ljust(start - 8, b"\0"))
      f.write(struct.pack("<H", len(entries)))
      for entry in entries:
          f.write(struct.pack("<HHII", *entry))
      f.write(struct.pack("<I3H", 0, 8, 8, 8))
  ```

- **Tool:** Python 3.15.3 and libvips 8.19.0 (`conda:libvips`, with
  libjpeg-turbo 3.2.2 for `cjpeg`, and libtiff 4.7.2), on macOS arm64, on
  2026-12-31. A second run wrote the same TIFFs.

- **Commands,** from this directory. `vips ppmsave` puts the time in a comment
  of the header, and the samples are the same each time.

  ```bash
  vips extract_band lossless_rgb.jpg $tmp/gray.v 0
  vips ppmsave $tmp/gray.v $tmp/gray.pgm
  cjpeg -lossless 1 $tmp/gray.pgm > $tmp/gray.jpg
  python3 one_tile.py rgb_progressive.jpg jpeg_tiff_progressive.tif 6
  python3 one_tile.py $tmp/gray.jpg jpeg_tiff_lossless_gray.tif 1
  python3 one_tile.py lossless_unmarked.jpg jpeg_tiff_lossless_rgb.tif 2
  vips ppmsave jpeg_tiff_progressive.tif jpeg_tiff_libvips_progressive.ppm
  vips ppmsave jpeg_tiff_lossless_gray.tif \
    jpeg_tiff_libvips_lossless_gray.pgm
  vips ppmsave jpeg_tiff_lossless_rgb.tif jpeg_tiff_libvips_lossless_rgb.ppm
  ```

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

## `gray_arithmetic.jpg` and `gray_arithmetic_progressive.jpg`

`gray_plain.jpg` in arithmetic coding, sequential and progressive: the same
coefficients, so libjpeg's decode of each is `gray_libjpeg.pgm`. Read by
`crates/core/tests/codec_masters.rs` and `crates/core/src/codec/simple/tests.rs`.

- **Source:** `gray_plain.jpg`.

- **Tool:** libjpeg-turbo 3.2.2's `jpegtran` and `djpeg`, of `conda:libvips`
  8.19.0, on macOS arm64, on 2026-12-31. A second run wrote the same bytes.

- **Commands,** from this directory:

  ```bash
  jpegtran -arithmetic gray_plain.jpg > gray_arithmetic.jpg
  jpegtran -progressive -arithmetic gray_plain.jpg \
    > gray_arithmetic_progressive.jpg
  djpeg gray_arithmetic.jpg | cmp - gray_libjpeg.pgm
  djpeg gray_arithmetic_progressive.jpg | cmp - gray_libjpeg.pgm
  ```

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

## `lossless_rgb.jpg` and `lossless_unmarked.jpg`

A 64×48 lossless JPEG that its Adobe segment says is RGB, and the same samples
with nothing that says what they are: no such segment, and components of the
names 1, 2 and 3. Read by `crates/core/src/codec/simple/tests.rs`.

- **Source:** the crop of `rgb_plain.png` where four of its pattern's blocks
  meet, and for `lossless_unmarked.jpg` the other file, its marks taken out by:

  ```python
  import sys

  data = open(sys.argv[1], "rb").read()
  start = data.index(b"\xff\xee\x00\x0eAdobe")
  data = bytearray(data[:start] + data[start + 16 :])
  frame, scan = data.index(b"\xff\xc3"), data.index(b"\xff\xda")
  data[frame + 10 : frame + 19 : 3] = data[scan + 5 : scan + 11 : 2] = b"\1\2\3"
  with open(sys.argv[2], "wb") as f:
      f.write(data)
  ```

- **Tool:** libvips 8.19.0 (`conda:libvips`, with libjpeg-turbo 3.2.2 for
  `cjpeg`) and Python 3.15.3, on macOS arm64, on 2026-12-26. A second run wrote
  the same bytes.

- **Commands:** `unmarked.py` is the script above.

  ```bash
  vips crop rgb_plain.png $tmp/seam.v 224 232 64 48
  vips ppmsave $tmp/seam.v $tmp/seam.ppm
  cjpeg -lossless 1 -rgb $tmp/seam.ppm > lossless_rgb.jpg
  python3 unmarked.py lossless_rgb.jpg lossless_unmarked.jpg
  ```

- **Licence:** this repository's own: the pattern is its own code's
  output, and the files hold nothing else.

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

## `vendor/pngsuite/`

PngSuite, the test files that Willem van Schaik made of every kind of PNG:
162 that a decoder is to read, and 14, whose names start with `x`, that it is
to refuse. It is another's work, so it is where the linters change nothing.
Read by `crates/harness/tests/conformance_pngsuite.rs`,
`crates/server/src/cli.rs` and, by links in its corpus, the fuzz target
`master_png`.

- **Source:** `PngSuite-2017jul19.tgz` of
  [www.schaik.com/pngsuite](http://www.schaik.com/pngsuite/), SHA-256
  `0294b244c95a8342c01b00010cf34abdcabc7c6a34fd0fe1bd963917537bfdc8`,
  fetched on 2026-12-31. All 178 files of it are here as they are: the 176
  PNG files, `PngSuite.LICENSE` and `PngSuite.README`. The SHA-256 of each is
  in [PINNED.toml](../../vendor/pngsuite/PINNED.toml).

- **Licence:** its own, the words of its `PngSuite.LICENSE`, of which
  [LicenseRef-PngSuite.txt](../../LICENSES/LicenseRef-PngSuite.txt) is a copy:
  "Permission to use, copy, modify and distribute these images for any purpose
  and without fee is hereby granted."

## `vendor/bmpsuite/`

bmpsuite, the test files that Jason Summers made of every kind of BMP, with a
reference picture for each kind that has one. It is another's work. Read by
`crates/harness/src/bmpsuite.rs`, which holds what the suite's page says of each
file, by tests of `crates/core/src/codec/tests.rs` and, by links in its corpus,
by the fuzz target `master_bmp`.

- **Source:** [PINNED.toml](../../vendor/bmpsuite/PINNED.toml) names the archive
  and its hash, and that of each file. The archive was fetched on 2026-12-31.
  Here are its 91 BMP files, the pictures and the page of `html/`, and
  `readme.txt`.

- **Licence:** the BMP files are in the public domain, by that readme, "except
  for the embedded ICC profiles". Two embed one. That of `q/rgb24prof.bmp` is
  the International Color Consortium's, whose
  [terms](https://www.color.org/profiles2.xalter) let it be "copied,
  distributed, embedded, made, used, and sold without restriction". That of
  `q/rgb24prof2.bmp` says "(c) 1998 Adobe Systems Inc." and states no terms. The
  file is here on the owner's reading of 2027-01-01, that a profile published to
  be embedded may be passed on inside a picture (iiif-server#660). The
  pictures, the page and the readme are not made by the generator, so they are
  under the suite's own licence, GPL-3.0-or-later.

## `vendor/exif-orientation/`

A landscape and a portrait photograph, each as nine JPEGs: one whose
orientation tag says 0, which is no orientation, and one for each of the
eight that EXIF defines. They are a suite of the gate and another project's
work, so they are not in this directory. Read by
`crates/harness/tests/conformance_exif_orientation.rs` and, by links in its
corpus, the fuzz target `master_jpeg`.

- **Source:**
  [recurser/exif-orientation-examples](https://github.com/recurser/exif-orientation-examples).
  [PINNED.toml](../../vendor/exif-orientation/PINNED.toml) has the commit, the
  SHA-256 of each file and what was not taken.

- **What tells two of them apart:** that project's `generator/generate.rb`
  draws each file's number in the middle of the photograph, turns the picture
  and only then compresses it. So two files of one photograph are the same
  picture as viewed, but for the number, and never the same samples.

- **Licence:** MIT, as its `LICENSE` says, whose copyright line is the one
  [REUSE.toml](../../REUSE.toml) names. Its `README.markdown` credits the
  landscape photograph to Pierre Bouillot and the portrait to John Salvino,
  both on Unsplash.

## `jxl-conformance/*/reference_image.npy`

The standard's own pictures of two cases of the JPEG XL conformance suite, the
next entry, which libvips does not read. Read by
`crates/harness/tests/conformance_jxl.rs`, which holds each to the SHA-256 that
its case's `test.json` names first.

- **Source:** the suite's publisher, at
  `https://storage.googleapis.com/jxl-conformance/objects/<SHA-256>`, on
  2026-12-31, as they are: `cmyk_layers` is
  `a01913d4e4b1a89bd96e5de82a5dfb9925c7827ee6380ad60c0b1c4becb53880`, and `spot`
  is `82de72e756db992792b8e3eb5eac5194ef83e9ab4dc03e846492fbedde7b58da`.

- **Licence:** CC0, as the suite's `testcases/README.md` has it of both cases.

## `vendor/jxl-conformance/`

The test streams of ISO/IEC 18181-3, of which `test:conformance-jxl` puts every
one through this server, and to which the corpus of the fuzz target `master_jxl`
links. It is another project's work, byte for byte.

- **Source:** [its manifest](../../vendor/jxl-conformance/PINNED.toml) names the
  repository, the commit, every file's SHA-256 and what was not taken. Each of
  the 40 cases is a directory with `test.json`, which says how near a decoder
  must be to the reference, and with the stream, `input.jxl`, but for four.

- **What is fetched:** `test.json` names the references by SHA-256, and the
  suite's publisher holds them at
  `https://storage.googleapis.com/jxl-conformance/objects/`. The streams `bike`,
  `bike_5`, `cafe` and `cafe_5` are of pictures of ITU-T T.24, whose notice bars
  a copy here, and are in the suite's own repository.
  `audit:conformance-jxl` fetches both. The reference picture of
  `mul_no_extra_channels`, which no `test.json` names, is in that repository
  too, and so here.

- **Licence:** BSD-3-Clause for the suite's own words and figures. Each stream
  is under the terms that `testcases/README.md` gives for the picture it is made
  of, which [REUSE.toml](../../REUSE.toml) states: CC0 for most, CC BY-SA 3.0
  for `animation_newtons_cradle`, `upsampling` and `upsampling_5`, CC BY 3.0 for
  `grayscale_public_university`, and Microsoft's for `progressive` and
  `progressive_5`.
  Eleven streams hold a colour profile of somebody else's, whose own copyright
  line stands there beside those terms: Adobe's in `grayscale`,
  `grayscale_jpeg`, the `_5` of each and `cmyk_layers`, Apple's in `patches`,
  `patches_5` and `patches_lossless`, Kodak's in `spot`, and Google's, which is
  under CC BY-SA 3.0, in `progressive` and `progressive_5`. The references hold
  no profile.

## `tests/suites/webp/`

The list of the WebP project's test data, and none of the data. The list has the
address, the commit and the SHA-256 of each file, by which
`mise run audit:conformance-webp` fetches it every week. It is of a suite and no
fixture, so it has a directory of its own.

- **Source:**
  [webmproject/libwebp-test-data](https://github.com/webmproject/libwebp-test-data)
  at commit `06ddd96e276c2c638a72d39d3c0f340afd61978c`: every WebP file of it,
  131, and what the project's decoder, `dwebp`, makes of them. That is
  `libwebp_tests.md5`, which has the MD5 of what it writes of 96, and, for the 33
  that `test_lossless.sh` pairs with a picture, the picture.

- **Licence:** none is stated for the pictures, so they are not copied. The
  repository holds no licence file, and each of its three scripts says that it is
  itself "distributed under the same terms as libwebp". The project was asked on
  2026-12-31 whether that is so of the whole repository.

## What a refused master is told to run

No fixture. The commands the server prints are run by the tests of
`crates/core/src/codec`, each program with the arguments that are printed, on
masters those tests make, and the pixels of each copy are compared with the
right ones. They run with the tools `mise.toml` pins: libvips 8.19.0
(`conda:libvips`) and OpenJPEG 2.5.4 (`conda:openjpeg`).

A copy whose colour the commands change, as from Lab, is compared with what the
same libvips makes of the same colours at the greatest depth a TIFF gives them.
For that depth itself the pixels are the fixture below.

## `remedy_lab_float_srgb.png`

What libvips makes, as sRGB, of 256×256 Lab pixels of 32-bit floats, whose
samples are varied. Read by `crates/core/src/codec/tests.rs`, which makes a TIFF
of the image. Where another version of libvips makes other colours, the tests
fail until this is made again.

- **Source:** the image, written to `$tmp/lab.raw` by:

  ```python
  import array
  import sys

  def high(x, y, channel):
      return (x * (2 * channel + 1) + y * (3 * channel + 2)) % 256

  def sample(x, y, channel):
      return high(x, y, channel) * 256 + high(y, x, channel)

  lab = array.array("f")
  for y in range(256):
      for x in range(256):
          lab.append(sample(x, y, 0) * 100 / 65535)
          lab.extend(sample(x, y, channel) / 256 - 128 for channel in (1, 2))
  with open(f"{sys.argv[1]}/lab.raw", "wb") as file:
      lab.tofile(file)
  ```

- **Tool:** libvips 8.19.0 (`conda:libvips`), on macOS arm64, on 2026-12-26.

- **Commands,** the program above being `varied.py`:

  ```bash
  python3 varied.py $tmp
  vips rawload $tmp/lab.raw $tmp/lab.v 256 256 3 \
    --format float --interpretation lab
  vips colourspace $tmp/lab.v remedy_lab_float_srgb.png srgb
  ```

- **Licence:** this repository's own.
