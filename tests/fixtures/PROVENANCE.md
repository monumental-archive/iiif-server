# Where each fixture came from

A fixture is a record of what a tool produced on a date. A new one is
added by recording here how it was made, and its digest in
[SHA256SUMS](SHA256SUMS). Nothing in this repository regenerates them.

The masters are synthetic: each starts from a pattern computed by the
Python below, so no third party's picture is in any of them. In the
commands, `$tmp` is a scratch directory and the working directory is
this one.

## JPEG-in-TIFF, compared with libjpeg

Made 2026-12-22 on macOS arm64 with libvips 8.19.0 (conda-forge, with
libjpeg-turbo 3.2.2 and libtiff 4.7.2) and Python 3.15.3. Read by
`crates/core/tests/jpeg_tiff_vs_libjpeg.rs`.

The source is a smooth 2048×1536 pattern, so that JPEG's error is
bounded and every position is identifiable:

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

It was written to `$tmp/smooth.ppm`. libvips subsamples chroma (4:2:0)
below Q 90 and does not at or above it.

| File | Command |
| --- | --- |
| `jpeg_tiff_ycbcr420.tif` | `vips tiffsave $tmp/smooth.ppm jpeg_tiff_ycbcr420.tif --tile --tile-width 256 --tile-height 256 --pyramid --compression jpeg --Q 75` |
| `jpeg_tiff_ycbcr444.tif` | the same, to `jpeg_tiff_ycbcr444.tif`, with `--Q 95` |
| `jpeg_tiff_libjpeg_ycbcr420_192_192_384_384.ppm` | `vips crop jpeg_tiff_ycbcr420.tif $tmp/crop.v 192 192 384 384`, then `vips ppmsave $tmp/crop.v` to the file |
| `jpeg_tiff_libjpeg_ycbcr420_0_0_256_256.ppm` | the same, cropped at `0 0 256 256` |
| `jpeg_tiff_libjpeg_ycbcr444_192_192_384_384.ppm` | `vips crop jpeg_tiff_ycbcr444.tif $tmp/crop.v 192 192 384 384`, then `vips ppmsave $tmp/crop.v` to the file |
| `jpeg_tiff_libjpeg_ycbcr444_0_0_256_256.ppm` | the same, cropped at `0 0 256 256` |

`vips ppmsave` writes the time into a comment in the header, so a
second run differs there and nowhere else.

## JPEG 2000, compared with OpenJPEG

Made 2026-12-22 on macOS arm64 with OpenJPEG 2.5.4 (conda-forge),
Python 3.15.3 and numpy 2.5.5. Read by
`crates/core/tests/jp2_vs_openjpeg.rs`.

The source is a smooth square pattern, written once with `N = 8192` to
`$tmp/big.ppm` and once with `N = 4096` to `$tmp/mid.ppm`:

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

`opj_decompress -d` takes full-resolution coordinates, and `-r 2`
reduces by 2².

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

## The coordinate pattern in each source format

Made 2026-07-26. The TIFF was written by the newest libvips conda-forge
served that day, its version not recorded; the other four by libvips
8.18.4 and OpenJPEG 2.5.4. On 2026-12-22 libvips 8.19.0 and OpenJPEG
2.5.4 produced all five again, byte for byte.

The source is 1024×768, and every pixel encodes its own position, so a
test can assert an exact value anywhere:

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

It was written to `$tmp/pattern.ppm`.

| File | Command |
| --- | --- |
| `rgb_pyramid.tif` | `vips tiffsave $tmp/pattern.ppm rgb_pyramid.tif --tile --tile-width 256 --tile-height 256 --pyramid --compression deflate` |
| `rgb_pyramid.jp2` | `opj_compress -i $tmp/pattern.ppm -o rgb_pyramid.jp2 -t 512,512 -n 4` |
| `rgb_exact.jp2` | `opj_compress -i $tmp/pattern.ppm -o rgb_exact.jp2 -t 256,256 -n 4` |
| `rgb_plain.jpg` | `vips jpegsave $tmp/pattern.ppm rgb_plain.jpg --Q 92` |
| `rgb_plain.png` | `vips crop $tmp/pattern.ppm $tmp/pattern_small.v 0 0 512 384`, then `vips pngsave $tmp/pattern_small.v rgb_plain.png` |

The 512 px tiles of `rgb_pyramid.jp2` do not divide 768, so its bottom
row of tiles is partial: the common shape of a real scan, and the one
that caught a wrong region decode upstream (frames-sg/j2k issue 62).
The 256 px tiles of `rgb_exact.jp2` divide both sides, as the control.
`rgb_plain.png` is a crop, not a resize, so its pixels stay exact.

## Rotated images

This server's own responses, saved as served, to requests on
`rgb_pyramid.tif`. The first two were recorded on 2026-12-22 from
commit `c21bf13`, the third the same day from `39d0b4a`. Read by
`crates/core/tests/rotation.rs`.

| File | Request |
| --- | --- |
| `rgb_rotated_33.png` | `200,150,120,150/max/33/default.png` |
| `rgb_rotated_200_25.png` | `200,150,120,150/max/200.25/default.png` |
| `rgb_rotated_45.png` | `200,150,120,150/max/45/default.png` |

## Fuzzer findings

| File | Origin |
| --- | --- |
| `bomb_declared_512x16777335.png` | the 68-byte input `cargo fuzz` found on 2026-07-26, committed as found: a PNG header that declares 512×16777335 pixels |
