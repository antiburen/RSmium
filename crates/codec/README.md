# rsm-codec

Compression and checksums: inflate, zlib, gzip, brotli and zstd (one-shot and streaming), deflate
compressor, CRC32, Adler32 and base64.

## Allowed dependencies
None.

## Public interface
- `decompress(formato, entrada, max_salida)` and `Decoder` (streaming, the one the network uses).
- `inflate`, `zlib_decompress`, `gzip_decompress`, `brotli_decompress`, `zstd_decompress`.
- `is_zstd_window_error`: tells apart a zstd window larger than 8 MiB (Chrome gives
  `ERR_ZSTD_WINDOW_SIZE_TOO_BIG`).
- `deflate` (compressor), `base64`, `crc32`, `adler32`.

## Security invariants
- The output never exceeds `max_output`; there is no recursion.
- No allocation depends on sizes declared in the input (except the brotli window, capped
  at 16 MiB by the format, and the zstd window, capped at 8 MiB like Chrome).
- zstd: no dictionaries; a whole compressed block (<= 128 KiB) is the unit it waits for.

## How to test
`cargo test -p rsm-codec`. Tests with vectors in `tests/data` and in-house fuzzing
(`RSM_FUZZ_ITERS` raises the number of iterations). Not part of the smoke tests. `RSM_ZSTD_VECTORES`
points to external zstd frames (the `golden-decompression*` from the zstd repository or a libzstd
corpus with its `.raw`); `tests/gen_fixtures.py` regenerates `tests/data` (Python packages `brotli`
and `zstandard`).

## Key files
`src/inflate.rs`, `src/brotli.rs`, `src/zstd.rs`, `src/container.rs` (streaming), `src/deflate.rs`.
