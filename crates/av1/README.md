# rsm-av1

AV1 decoder for still images (AVIF), written from the AOMedia specification (AV1 Bitstream & Decoding Process
Specification). Scalar and without `unsafe` (`#![forbid(unsafe_code)]`).

It decodes the shown intra frame: OBUs, sequence and frame headers, tiles, symbol decoder with adaptive CDFs,
intra prediction (directional with filter and edge upsampling, DC, smooth, Paeth, recursive filter, palette and
chroma from luma), coefficients, per-segment and delta quantization, quantization matrices, inverse transforms
(DCT from 4 to 64, ADST, identity and lossless WHT), deblocking, CDEF and loop restoration (Wiener and
self-guided), intra block copy (intrabc: vector stack, transform tree and inter types, bilinear prediction).
8, 10 and 12 bits; 4:2:0, 4:2:2, 4:4:4 and monochrome.

## Memory
A single frame: CDEF filters in place by rows of 64 superblocks (it reads from a copy of the row and two rows of
margin) and loop restoration by stripes (it reads from a copy of the stripe and of the deblocked rows at its edges,
saved before CDEF). The output reuses the planes. `work_bytes` counts it according to the format: in 4:2:0, 3 B
per pixel of planes (`u16`, 1.5 samples per pixel) plus 1 B per pixel of per-block data and little more; a
4000x3000 photo in 4:2:0 needs about 56 MB.

## Allowed dependencies
None.

## Public interface
`decode_still(config, data, limits) -> Frame` (`u16` planes without margin), `probe(config, data)` (headers
only), `work_bytes(width, height, mono, sub_x, sub_y)`, `Frame`, `Color`, `Limits`, `Error`.

## Not supported
These return `Error::Unsupported`: super-resolution, several spatial layers and inter or hidden frames. An intrabc
vector that does not satisfy `is_mv_valid` (outside the tile or inside the delay) is `Corrupt`. Film grain is
parsed but not synthesized (the image comes out without grain).

## Security invariants
- The frame size is checked against `Limits` (pixels, side, working memory with `work_bytes` and, if given, the
  exact size declared by the container) and against the sequence maximum before allocating anything.
- A tile that runs out is padded with zeros, as the specification requires, and reading past it returns
  `Truncated`; no value from the stream indexes outside the tables or the planes.
- `leb128` and tile sizes are checked against the remaining data.

## Third-party data
`src/tables*.rs` are numeric tables from the specification (initial CDFs, quantizers, scan orders, filter
kernels), an exception approved in `docs/RULES.md`. They were generated with a script from the specification text.

## How to test
`cargo test -p rsm-av1`: individual pieces (bit reader, symbol decoder, transforms), valid headers with random
tiles and mutated streams (no panics). External vectors: with `RSM_AV1_VECTORES=<dir>` the first frame of every
`.ivf` in the directory is decoded and compared with its `.md5` (libaom's `av1-1-b8-*` vectors, downloaded
separately and not part of the repository).

## Key files
`src/lib.rs` (OBUs and tiles), `src/obu.rs` (headers), `src/decode.rs` (block syntax), `src/residual.rs`
(coefficients), `src/predict.rs`, `src/transform.rs`, `src/filter.rs`, `src/symbol.rs`.
