# rsm-codec

Compression and checksums: inflate, zlib, gzip and brotli (one-shot and streaming), deflate compressor,
CRC32, Adler32 and base64.

## Allowed dependencies
None.

## Public interface
- `decompress(formato, entrada, max_salida)` and `Decoder` (streaming, the one the network uses).
- `inflate`, `zlib_decompress`, `gzip_decompress`, `brotli_decompress`.
- `deflate` (compressor), `base64`, `crc32`, `adler32`.

## Security invariants
- The output never exceeds `max_output`; there is no recursion.
- No allocation depends on sizes declared in the input (except the brotli window, capped
  at 16 MiB by the format).

## How to test
`cargo test -p rsm-codec`. Tests with vectors in `tests/data` and in-house fuzzing
(`RSM_FUZZ_ITERS` raises the number of iterations). Not part of the smoke tests.

## Key files
`src/inflate.rs`, `src/brotli.rs`, `src/container.rs` (streaming), `src/deflate.rs`.
