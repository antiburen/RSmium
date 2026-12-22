# rsm-codecs

In-house decoders: Opus (with multistream), Vorbis I, MP3 (layer III of MPEG-1, 2 and 2.5), FLAC and VP9 profile 0,
8-bit; VP8 pending. The media process uses them and, for `decodeAudioData` (Opus, Vorbis, MP3 and FLAC), so does the
renderer through `rsm-webapi-audio`: there they run inside the renderer's sandbox, like WAV. Study and plan in
`docs/WEBM.md`.

## Allowed dependencies
`rsm-arch`, only for the safe SIMD layer (`rsm_arch::simd`). In tests and examples, also `rsm-media` (WebM
demuxer) and, from `rsm-sys`, MD5 via CNG and the process CPU time.

## Public interface
`opus` (`OpusDecoder`, `MultiDecoder`, `Head`, `parse_packet_ext`), `mp3` (`Decoder`, `Header`, `SideInfo`),
`flac` (`Decoder`, `StreamInfo`, `FrameHeader`, `parse_metadata`, `crc8`, `crc16`), `vorbis` (`Decoder`, `Ident`,
`Setup`, `is_comment`), `vp9` (`Decoder`, `Frame`, `Plane`).

## Security invariants
- `#![forbid(unsafe_code)]`.
- Every packet is hostile: no panics, bounded sizes (`vp9::MAX_DIMENSION`, `vp9::MAX_PIXELS`) and no unbounded
  allocation dictated by the input.
- FLAC uses no tables (the CRCs are computed). Neither does Vorbis: the dB table of floor 1 is computed with its
  formula (it differs from the one printed in the specification by 1e-6 relative at most), and so are the windows and
  the twiddles of the transform. The memory of the Vorbis setup is taken from a budget before it is reserved.
- Tables: the VP9 ones come from the specification document (each one names its section); the Opus ones, from
  RFC 6716 with its BSD notice; the MP3 ones, from minimp3 (CC0), and the rest of MP3 (windows, cosines, inverse
  quantization, intensity) is computed (third-party data, `docs/RULES.md`).

## How to test
`cargo test -p rsm-codecs --release`. Conformance against the official vectors if their folders are given:
`RSM_OPUS_VECTORES` (RFC 8251) and `RSM_VP9_VECTORES` (VP9 vectors with their `.md5`); they print `SUITE` lines
for `pruebas/minimos.txt`. MP3 is compared in its tests with Media Foundation (files from its encoder and synthetic
streams that cover the whole syntax) and with values measured in Chrome where the two differ; FLAC, with a test
encoder (every subframe type) and with Media Foundation (`tests/flac.rs`); Vorbis, with a generator of random streams
(`src/vorbis/synthetic.rs`: floors 0 and 1, residues 0, 1 and 2, couplings, submaps and truncated packets) and
digests of what Chrome gives with them (`src/vorbis/tests.rs`). Performance:
`cargo run --release -p rsm-codecs --example medir_codecs -- <webm> audio|video`.

## Key files
`src/opus/mod.rs`, `src/opus/silk.rs`, `src/opus/celt.rs`, `src/vorbis/mod.rs`, `src/mp3/mod.rs`,
`src/mp3/layer3.rs`, `src/flac/mod.rs`, `src/vp9/mod.rs`, `src/vp9/decode.rs`, `src/vp9/recon.rs`, `src/vp9/lf.rs`,
`src/vp9/tests.rs`. SIMD kernels (inter prediction, loop filter, transforms), each one tested against its scalar
version: `src/dsp/` (`mc.rs`, `lf16.rs`, `kernels.rs`, `txfm_x8.rs`).
