# Where the fixtures came from

The digests are in [SHA256SUMS](SHA256SUMS). An entry here records how a
fixture was made, so that it can be made again.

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

## `jp2_*`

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

## `rgb_rotated_*.png`

Expected outputs of the rotation sampler. Read by
`crates/core/tests/rotation.rs`.

- **Source:** `rgb_pyramid.tif`.

- **Tool:** this server, on 2026-12-22: each file is its response, saved
  as served. `rgb_rotated_45.png` was recorded again the same day, when
  the sampler's arithmetic changed (`39d0b4a`).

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
