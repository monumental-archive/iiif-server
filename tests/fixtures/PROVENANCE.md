# Where the fixtures came from

The digests are in [SHA256SUMS](SHA256SUMS). An entry here records how a
fixture was made, so that it can be made again.

## `iiif_validator_reference.tif`

The reference image of the official IIIF validator, which both of its
suites compare every response with. It is another project's work.

- **Source:** `html/67352ccc-d1b0-11e1-89ae-279075081939.png` in
  [IIIF/image-validator](https://github.com/IIIF/image-validator) at
  commit `1740893f1fb22960142071a9f3d1c99122a190c7`, SHA-256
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
