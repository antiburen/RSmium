# rsm-codecs

In-house WebM decoders: Opus (with multistream) and VP9 profile 0, 8-bit; VP8 and Vorbis pending.
Only the media process will use them; the renderer does not link them. Study and plan in `docs/WEBM.md`.

## Allowed dependencies
`rsm-arch`, only for the safe SIMD layer (`rsm_arch::simd`). In tests and examples, also `rsm-media` (WebM
demuxer) and, from `rsm-sys`, MD5 via CNG and the process CPU time.

## Public interface
`opus` (`OpusDecoder`, `MultiDecoder`, `Head`, `parse_packet_ext`), `vp9` (`Decoder`, `Frame`, `Plane`).

## Security invariants
- `#![forbid(unsafe_code)]`.
- Every packet is hostile: no panics, bounded sizes (`vp9::MAX_DIMENSION`, `vp9::MAX_PIXELS`) and no unbounded
  allocation dictated by the input.
- Tables: the VP9 ones come from the specification document (each one names its section); the Opus ones, from
  RFC 6716 with its BSD notice (third-party data, `docs/RULES.md`).

## How to test
`cargo test -p rsm-codecs --release`. Conformance against the official vectors if their folders are given:
`RSM_OPUS_VECTORES` (RFC 8251) and `RSM_VP9_VECTORES` (VP9 vectors with their `.md5`); they print `SUITE` lines
for `pruebas/minimos.txt`. Performance: `cargo run --release -p rsm-codecs --example medir_codecs -- <webm> audio|video`.

## Key files
`src/opus/mod.rs`, `src/opus/silk.rs`, `src/opus/celt.rs`, `src/vp9/mod.rs`, `src/vp9/decode.rs`, `src/vp9/recon.rs`,
`src/vp9/lf.rs`, `src/vp9/tests.rs`. SIMD kernels (inter prediction, loop filter, transforms), each one tested
against its scalar version: `src/dsp/` (`mc.rs`, `lf16.rs`, `kernels.rs`, `txfm_x8.rs`).
