# rsm-image

PNG/APNG, JPEG, GIF, WebP (VP8 and VP8L), BMP and ICO decoders, on-demand animations and a
PNG encoder. Everything to premultiplied RGBA8. AVIF: the HEIF container (`avif.rs`), the YUV to RGB conversion
(`yuv.rs`) and AV1 through `rsm-av1` (8 to 12 bits, any subsampling).

## Allowed dependencies
`rsm-codec`, `rsm-av1`.

## Public interface
`detect`, `read_info`, `decode`, `decode_scaled` (1/2, 1/4, 1/8), `Animation`, `Image`, `Limits`, `encode_png`.

## Security invariants
- Declared dimensions are checked against `Limits` before allocating anything.
- A truncated image returns what was decoded up to the cut (`complete == false`), without panicking.
- JPEG: at most 99 scans (each one walks the whole image); with 100 or more decoding fails, as in Chrome.
- AVIF: caps on boxes, items, extents, properties, references, tiles, `av1C` OBUs and ICC (`avif::MAX_*`); item
  data never adds up to more than the file; each image is checked against `Limits` (also for 16-bit planes)
  before decoding it, and the planes the decoder hands back are validated before reading them.

## How to test
`cargo test -p rsm-image` (vectors in `tests/data`, fuzzing with `RSM_FUZZ_ITERS`; external AVIF images with their
PNG in `RSM_AVIF_IMAGENES`). Not part of the smoke tests: it is covered by `rsm-engine` when loading images.
Performance: `examples/imgtool.rs`.

## Key files
`src/png.rs`, `src/jpeg.rs`, `src/gif.rs`, `src/webp.rs`, `src/vp8.rs`, `src/vp8l.rs`, `src/anim.rs`.
