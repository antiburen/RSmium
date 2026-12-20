# rsm-image

PNG/APNG, JPEG, GIF, WebP (VP8 and VP8L), BMP and ICO decoders, on-demand animations and a
PNG encoder. Everything to premultiplied RGBA8.

## Allowed dependencies
`rsm-codec`.

## Public interface
`detect`, `read_info`, `decode`, `decode_scaled` (1/2, 1/4, 1/8), `Animation`, `Image`, `Limits`, `encode_png`.

## Security invariants
- Declared dimensions are checked against `Limits` before allocating anything.
- A truncated image returns what was decoded up to the cut (`complete == false`), without panicking.

## How to test
`cargo test -p rsm-image` (vectors in `tests/data`, fuzzing with `RSM_FUZZ_ITERS`). Not part of the smoke tests:
it is covered by `rsm-engine` when loading images. Performance: `examples/imgtool.rs`.

## Key files
`src/png.rs`, `src/jpeg.rs`, `src/gif.rs`, `src/webp.rs`, `src/vp8.rs`, `src/vp8l.rs`, `src/anim.rs`.
