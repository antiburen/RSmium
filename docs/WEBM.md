# In-house WebM decoder (VP8, VP9, Opus, Vorbis): preliminary study

Today WebM is decoded with the Microsoft Store codecs, which can only be found with the user's identity; that is why the
"extensions" media profile exists, with less isolation and off by default (see `docs/ARCHITECTURE.md`). With in-house
decoders inside the strict media process, that relaxation goes away. This document gathers what has been published, how
much CPU Chrome spends today, how much can be achieved without `unsafe`, and in what order to do it. There is no decoding
code yet.

Summary:
- There are Rust decoders for all four codecs, almost all from 2026 and by a single author. None of them can serve as a
  base: rule 1 of `docs/RULES.md` forbids copying code. Useful as guides are the VP9 decoders that claim full conformance
  (`vp9dec`, `rusty_vp9`), the Opus decoders that publish measurements against libopus (`opus-pure`, `opus-rs`) and, for
  Vorbis, `lewton`. The specifications remain the main guide.
- Figure to match on this machine, in CPU per video frame: VP9 1080p about 5 ms and 2160p about 28-34 ms (Chrome, libvpx).
  Media Foundation spends 7.5-11 ms and 33-46 ms. For Opus, Media Foundation is faster than Chrome.
- Matching libvpx on VP9 **is not achievable with safe Rust alone**: in Rust 1.100 no SIMD intrinsic can be called without
  `unsafe` from a normal function, and autovectorization leaves the kernels 2 to 4 times behind hand-written SIMD. It is
  achievable if `rsm-sys` offers a safe entry point (about 300 lines, see "Proposal"), which requires a decision on rule 3.
  Opus and Vorbis cost so little that SIMD makes no difference.

## 1. Existing decoders in Rust

Licenses, versions and size (lines of code) come from crates.io as of this study; maturity, conformance and performance
are what each project claims, not verified here. No code from any of them has been downloaded or copied.

Compatibility with GPL-3.0-only: MIT, BSD-3-Clause and Apache-2.0 are compatible. MIT and BSD require keeping the copyright
notice and the license text. Apache-2.0 additionally requires keeping the `NOTICE` and marking modified files. MPL-2.0 is
compatible through its secondary licenses clause (§3.3): derived files remain MPL and the whole can be GPL. A
"source-available" license or the AGPL are not compatible. All of this would only matter if rule 1 were changed: reading a
project as a guide and writing our own code does not inherit its license, although it is worth citing it in the code.

### VP9

| Project | License | Claimed status | `unsafe` / SIMD / dependencies | Published performance | Use |
|---|---|---|---|---|---|
| [`vp9dec`](https://github.com/ChanyaVRC/vp9dec) 0.2 | MIT | Profiles 0-3, 315/315 official vectors with MD5, and the `invalid-*` ones fail where libvpx does; 13.5 k lines | `unsafe` in the thread views ([notes](https://github.com/ChanyaVRC/vp9dec/blob/main/docs/implementation-notes.md)); AVX2 detected at runtime for inter prediction, loop filter and transforms; `std` only | No figures | Guide, the best one: written from the specification, no dependencies, and explains threading by tile columns and a wavefront loop filter |
| [`rusty_vp9`](https://github.com/Remade-With-Rust/remade_ffmpeg_rs/tree/main/crates/rusty_vp9) 0.4 | Apache-2.0 | Profiles 0-3, 314 libvpx vectors; also encodes; 30 k lines | AVX2 and NEON at runtime; no dependencies | Single thread against FFmpeg's native VP9: 0.84x at 1080p, 0.54x at low-bitrate 1080p, 1.02-1.11x at CIF ([README](https://github.com/Remade-With-Rust/remade_ffmpeg_rs/blob/main/crates/rusty_vp9/README.md)) | Guide; its own measurement shows that even with AVX2 it does not reach FFmpeg |
| [`vp9-mt`](https://github.com/alhazen-rs/vp9-mt) 0.1 | Apache-2.0 | Fork of `rusty_vp9` 0.1.1 with threads; identical to libvpx with 1-16 threads | No `unsafe` in the threading, clean under Miri | 2.6x with 12 threads on 10-bit 4K | Guide for threading without `unsafe` |
| [`veloster-vp9`](https://docs.rs/veloster-vp9/latest/veloster_vp9/) 0.1 | MIT or Apache-2.0 | From specification v0.6; 7 k lines; 92 downloads | Not stated | Not stated | Not usable: no demonstrated conformance |
| [`oxideav-vp9`](https://github.com/OxideAV/oxideav-vp9) 0.0.16 | MIT | "Header, boolean decoder and partial intra" | Not stated | Not stated | Not usable: incomplete |
| [`rivet-vp9`](https://github.com/safewords/rivet-vp9) | Open Encoding Attribution 1.0 ("source-available") | 352/353 vectors | SSE4.1/AVX2/NEON | 95 fps 1080p single thread (Ryzen 9 9950X) | Not usable: incompatible license |

For AV1, [rav1d](https://www.memorysafety.org/blog/rav1d-perf-bounty/) (a translation of dav1d that keeps its assembly)
ended up 5 % behind dav1d. [`rav1d-safe`](https://docs.rs/crate/rav1d-safe/0.5.7/source/README.md) (AGPL) replaces the
assembly with safe SIMD and is 1.47-1.56 times slower. It is the closest public reference for what giving up hand-written
SIMD costs.

### VP8

| Project | License | Status | Use |
|---|---|---|---|
| [`oxideav-vp8`](https://docs.rs/oxideav-vp8) 0.2 | MIT | "Clean-room" rewrite in progress; claims to decode inter frames with golden and alternate references, no official vectors | Not usable as a base; at most, for cross-checking |
| [`oximedia-codec`](https://docs.rs/crate/oximedia-codec/0.1.5/source/src/vp8/decoder.rs) 0.1.5 | Apache-2.0 | Inter frames come out grey: there is no motion compensation | Not usable |
| `image-webp`, `zenwebp` | MIT/Apache | Key frames only (WebP) | Add nothing over what we have |

The best option for VP8 is our own: `crates/image/src/vp8.rs` already decodes key frames (boolean decoder, coefficients,
intra, IDCT/WHT and loop filter, 1,100 lines) according to [RFC 6386](https://www.rfc-editor.org/rfc/rfc6386). The RFC
includes the complete reference decoder, which serves as a guide.

### Opus

| Project | License | Claimed status | `unsafe` / SIMD / dependencies | Published performance | Use |
|---|---|---|---|---|---|
| [`opus-pure`](https://github.com/stephenberry/opus-pure) 0.2 | BSD-3-Clause | 12/12 RFC 6716 vectors; SILK identical to libopus; CELT concealment is not exact (83-112 dB); 35 k lines | Hand-written SIMD (SSE/AVX/AVX2/NEON); no dependencies | Decoding: 0.84-1.02x libopus (M1 Pro) | Guide for performance |
| [`opus-rs`](https://github.com/restsend/opus-rs) 0.1 | BSD-3-Clause | Translation of libopus, compared bit by bit; 34 k lines | `forbid(unsafe_code)`; safe SIMD with the `fearless_simd` crate | Decoding: takes 0.911 times as long as libopus on average and 1.005 times on high-bitrate CELT (Zen 5, AVX2) | Guide: it is a translation, useful for understanding libopus, not for copying its structure |
| [`rusty-opus`](https://crates.io/crates/rusty-opus) 1.2 | BSD-3-Clause | Claims to be bit-exact on the 12 vectors; 34.5 k lines | No C or FFI | Not stated | Secondary guide |
| [`symphonia-opus`](https://docs.rs/symphonia-opus/latest/symphonia_opus/) 0.1.3 | MPL-2.0 | 120 official runs (12 vectors x sample rates x channels); SILK exact, CELT within 1 LSB; 20 k lines | `forbid(unsafe_code)`; depends on `symphonia-core` and `log` | Not stated | Architecture guide in safe Rust |
| [`opus-decoder`](https://docs.rs/opus-decoder) 0.1 | MIT or Apache-2.0 | Safe Rust, ports libopus algorithms; 12 k lines | No `unsafe` | Not stated | Secondary guide |
| `ruopus`, `oxideav-opus` | MIT | Young, no published conformance | | | Not usable |

The normative reference is the code of [RFC 6716](https://www.rfc-editor.org/rfc/rfc6716) with the RFC 8251 errata.

### Vorbis

| Project | License | Status | Use |
|---|---|---|---|
| [`lewton`](https://github.com/RustAudio/lewton) 0.10 | MIT or Apache-2.0 | Mature (since 2015, 12 M downloads), `forbid(unsafe_code)`, written from the specification with `stb_vorbis` for cross-checking; unchanged since 2021; 4.7 k lines | Guide |
| [`symphonia-codec-vorbis`](https://github.com/pdeljanov/Symphonia) 0.6 | MPL-2.0 | Mature, 2 k lines; according to its [benchmarks](https://www.github.com/pdeljanov/Symphonia/blob/master/BENCHMARKS.md), between 5 and 12 % slower than FFmpeg | Guide |

The main guide is Xiph's Vorbis I specification.

## 2. Benchmark: the figure to match

### How it was measured
- Machine: Intel Core i5-12600KF (6 P-cores with HT and 4 E-cores, 16 threads), Windows 11, Chrome 159, Rust 1.100.1. The
  machine had other unrelated load during the measurements, so each figure was repeated between 4 and 8 times and the median
  and minimum are given. The minimum is the least disturbed measurement.
- Material, outside the repository: "007 Volcano eruption of Litli-Hrútur in Iceland in 2023", by Giles Laurent (Wikimedia
  Commons, CC BY-SA 4.0). The original is VP9 at 3840x2160, 30 fps, 23.8 s, 714 video frames, 18 Mb/s, with stereo Opus audio
  at 48 kHz. The 1080p VP9 version on Commons is 4 Mb/s.
- Chrome, headless and entirely in software: `--headless --disable-gpu`, a temporary `--user-data-dir`, `--mute-audio`, and
  no extensions or background network traffic. Pages and files are served from 127.0.0.1. For video, WebCodecs
  `VideoDecoder` with `hardwareAcceleration: "prefer-software"` (in Chrome this is libvpx): the WebM is demuxed in JavaScript
  before measuring and everything is decoded as fast as possible. For audio, `OfflineAudioContext.decodeAudioData` 40 times
  (FFmpeg with libopus, which also demuxes and converts). The CPU of all Chrome processes is summed between two marks on the
  page. That harness launches processes, so it is not in the repository (the project rules forbid `std::process::Command`).
- Media Foundation (the current path): `cargo run --release -p rsm-sys --example medir_webm -- <archivo.webm> video|audio [veces]`.
  It demuxes everything before measuring, decodes with the player's threads and measures the process CPU
  (`rsm_sys::process::current_cpu_time`).

### Results

CPU per video frame (all threads), in ms:

| | Chrome (libvpx) median / minimum | Media Foundation median / minimum |
|---|---|---|
| VP9 1920x1080 (n = 8) | 7.5 / **4.8** | 9.3 / 7.5 |
| VP9 3840x2160 (n = 7-8) | 34.1 / **28.4** | 42.4 / 32.6 |

Opus at 48 kHz stereo, in seconds of audio per second of CPU (higher is better):

| | Chrome (decodeAudioData) | Media Foundation |
|---|---|---|
| Median / maximum (n = 7-8) | 701x / 859x | 1080x / **1454x** |

Real-time playback in Chrome (muted `<video>`, 15 s): 1080p30, 54 % of one core in total (36 % in the renderer);
2160p30, 167 % of one core and 9 dropped video frames out of 452.

Target:
- VP9 8-bit: at most **5 ms of CPU per video frame at 1080p and 28-30 ms at 2160p** with this material, measured as above.
  libvpx is between 1.15 and 1.55 times more efficient than the Store decoder.
- Opus: at most **1.2 ms of CPU per second of stereo audio** (Chrome, which also demuxes). What is measured in Chrome is not
  just libopus: the figure to match is its maximum, and it is worth getting close to Media Foundation's, which is already
  better. In absolute terms it is on the order of 0.1 % of one core.
- Once the in-house decoder exists, `medir_webm` will get a mode to measure it under the same conditions.

## 3. Can libvpx be matched without `unsafe`?

### What Rust 1.100 allows (verified by compiling)
- Value intrinsics (`_mm_add_epi16`, `_mm_madd_epi16`...) are safe **only inside a function with `#[target_feature]`** that
  includes their feature. Outside one, even SSE2 (which every x86-64 has) gives E0133. Enabling the feature for the whole
  binary (`-C target-cpu=x86-64-v3`) changes nothing; the compiler warns about it: "the avx target feature being enabled in
  the build configuration does not remove the requirement to list it in `#[target_feature]`".
- A `#[target_feature]` function can be declared safe (not `unsafe fn`). It can be called without `unsafe` from another one
  with the same feature, but not from a normal function: an `unsafe` is always needed at the entry.
- Loads and stores (`_mm_loadu_si128`, `_mm256_storeu_si256`) take pointers and are always `unsafe`. `__m128i` cannot be
  built from an `[i16; 8]` with `From`, and `std::simd` is still unstable (`portable_simd`).
- Conclusion: with rule 3 as it stands, the code in `rsm-media` cannot use a single intrinsic. Only autovectorization is
  left, with SSE2 or with whatever baseline is set for the whole binary. Windows 11 24H2 requires x86-64-v2 (SSE4.2), but not
  AVX2, which is missing on some supported Pentium and Celeron CPUs.

### Microbenchmark
`cargo run --release -p rsm-media --example medir_vp9` measures the 8x8 inverse DCT with addition to the destination
(`vpx_idct8x8_64_add`) and the two-pass 8-tap convolution of motion prediction (`vpx_convolve8`), at 8x8, 16x16 and 64x64.
Each kernel has a scalar version like the C one and versions written for the autovectorizer: fixed 32-bit lanes, or 16-bit
lanes with saturating additions in libvpx's order, which is exact. The program checks that they all give the same result.
The variants with libvpx-style intrinsics (SSE2 for the DCT, SSSE3 and AVX2 for the convolution) need `unsafe` and were
measured outside the repository with the same harness. Figures are minimums of 3 passes pinned to a P-core, in ns per block:

| Kernel | Scalar | Autovectorized, baseline binary (SSE2) | Autovectorized, x86-64-v2 | Autovectorized inside an AVX2 function | Hand-written, like libvpx |
|---|---|---|---|---|---|
| IDCT 8x8 | 323 | 89 | 63 | 42 | **26** (SSE2) |
| Convolution 8x8 | 619 | 63 | 64 | 56 | **33** (SSSE3) |
| Convolution 16x16 | 1977 | 211 | 210 | 120 | **71** (AVX2) |
| Convolution 64x64 | 10312 | 2880 | 3089 | 1582 | **662** (AVX2) |

Gap with the hand-written code: plain autovectorized, 1.9-4.3 times slower; inside an AVX2 function (one `unsafe` per tile
or video frame), 1.6-2.4 times. With the same intrinsics written in safe code (proposal below), the machine code is the one
in the "hand-written" column.

### Estimate for a complete decoder
Our own estimate, not measured: in a VP9 decoder like libvpx, half or a bit more of the time goes into SIMD kernels (inter
prediction, loop filter, transforms, intra). The rest is entropy decoding and control, scalar in C too; in Rust, 5-10 % is
lost there to bounds checks if they are not taken care of. With that:

| Option | Kernels vs. libvpx | Whole decoder vs. libvpx |
|---|---|---|
| A. Safe Rust only, autovectorized | 2-4x | **1.6-2.2x** CPU |
| B. One entry `unsafe` per tile in `rsm-sys`, autovectorized inside | 1.6-2.4x | 1.4-1.8x |
| C. B plus intrinsics written in safe code on top of `rsm-sys` wrappers | ~1x | **1.0-1.1x** |

The published figures agree: `rusty_vp9`, with AVX2, runs at between 0.54 and 1.1 times FFmpeg's speed; `rav1d-safe`,
without assembly, is 1.5 times slower than dav1d; `opus-rs` and `opus-pure`, with SIMD, match libopus.

**Answer:** without any `unsafe`, no. The expected outcome is spending between 1.6 and 2.2 times Chrome's CPU on VP9, which
is below Media Foundation today at 4K. With option C, yes, with a small margin that will have to be measured piece by piece.
For Opus and Vorbis the rule does not matter in practice: decoding is on the order of 0.1 % of one core, and SIMD only
affects the MDCT and a few CELT correlations.

### Proposal for option C (needs approval regarding rule 3)
An `rsm_arch::simd` module (first in `rsm-sys`, moved to `rsm-arch` with the CPU instructions), with all its `unsafe` inside that crate:
- Capability witness tokens (`Ssse3`, `Avx2`): zero-sized types that only CPU detection constructs.
- A macro that declares, in the crate using it, a `#[target_feature]` function with a body written by the user and a safe
  wrapper that requires the witness token. The `unsafe` call is in the macro's text, in `rsm-sys`. Verified: with
  `unsafe_code = "deny"` in the user crate, the expansion compiles, and an `unsafe` written in the body is still rejected.
  It is sound because the witness token proves the feature and the body is checked as safe code.
- Loads and stores from fixed-size references (`&[u8; 16]`, `&mut [i16; 8]`...), as safe `#[target_feature]` functions.

The open question is one of interpretation: the rule says "`unsafe` only in `rsm-sys`", and the text complies, but the
effect takes place in another crate. If it is not accepted, option A is what remains and the performance target would not
be met for VP9.

## 4. Plan

Each piece is accepted when it meets its conformance and performance targets and when it withstands hostile data:
truncated and mutated files with a fixed seed, no panics, limits in constants, and memory reserved only for sizes already
validated against `MAX_VIDEO_SIDE`/`MAX_VIDEO_PIXELS`. The official vectors never go into the repository: the tests read
them from a folder given by an environment variable and are skipped if it does not exist. The MD5 sums of the vectors are
computed with CNG (`rsm-sys`), not with an in-house MD5 (rule 2).

The codecs would go in a new crate with no system dependencies, depending only on `std`, or in modules of `rsm-media`.
Size estimate, in lines of Rust including tests; in parentheses, the size of the reference projects:

| Order | Piece | Size | Conformance |
|---|---|---|---|
| 0 | WebM/Matroska demuxer (EBML, tracks, clusters, blocks and lacing, `Cues` for seeking, unknown sizes) in `rsm-media`, like `fmp4` | 1.5-2 k | Files from Commons and the `.webm` files from the libvpx vectors; mutated data |
| 1 | Opus: range decoder, SILK, CELT (MDCT with an in-house FFT), hybrid, stereo, basic concealment, WebM channel mapping | 9-12 k (12-35 k) | The 12 vectors of RFC 6716/8251 with the `opus_compare` quality measure, which has to be rewritten (~200 lines) |
| 2 | VP9 profile 0, 8-bit: headers, probabilities and adaptation, partition tree, intra, inter (8 taps, reference scaling), the four transforms from 4 to 32 and ADST, loop filter, segmentation, tiles and threading by columns and wavefront loop filter; then the SIMD kernels | 13-17 k (13.5-30 k) | The libvpx profile 0 `vp90-2-*` vectors, MD5 per video frame |
| 3 | VP8 inter: reuses `crates/image/src/vp8.rs` (which would become shared) and adds motion vectors, partitioning, six-tap and bilinear filters, golden and alternate references, persistent probabilities and segment map | 3-4 k new | `vp80-00-comprehensive-001` to `-017`, MD5 |
| 4 | Vorbis: headers, floor 0 and 1, residue 0-2, coupling, IMDCT and windows | 3-4 k (2-4.7 k) | There are no official vectors: compare against another reference decode, for example Chrome's, with a tolerance |
| - | `rsm_arch::simd` (if approved) | ~300 | Tests for the wrappers |

Integration, without relaxing anything:
- In the media process, `Container::WebM` stops going to Media Foundation: in-house demuxer and decoders. They deliver I420
  video frames (the `publish` path already accepts them) and interleaved `f32` samples into the same audio ring. The clock,
  the bounded cache, seeking and the rest of the player do not change. Media Source Extensions could accept WebM with the
  same demuxer (`isTypeSupported` would answer `true` for VP9/Opus).
- WebM plays in the **"strict"** profile by default. `MediaProfile::Extensions`, its setting and its test are removed once
  the in-house VP8 and VP9 are complete. In the meantime, whatever is not yet in-house stays behind the setting, as today.
- A process that only decodes with in-house code does not even need `registryRead`, which exists because of `MFStartup`. A
  third profile, "in-house", would be exactly the renderer sandbox without any relaxation. It is optional, and the browser
  decides it at launch according to the container.
- `canPlayType` answers according to what is in-house, not according to what is installed on Windows. `docs/STATUS.md` is
  updated with what plays and what does not (Vorbis in Ogg or Opus in Ogg stay out until there is an Ogg demuxer).
- Threads: the same steps as `video_threads` for VP9; audio, one per player as today.
- Performance gate: before changing the default, `medir_webm` with the in-house decoder against the figures in section 2,
  on the same machine and under the same conditions.

## 5. Phase 2 progress

Decision taken: GPU decoding (DXVA) when available and, otherwise, in-house decoders accelerated with `rsm_arch::simd`. No
code is copied from any third-party project.

- Done: `rsm_arch::simd` (witness tokens `Ssse3`/`Sse41`/`Avx2`, `simd_fn!`, loads and stores from references, and
  `chunk`). There are tests, and `compile_fail` doctests that show that an `unsafe` written in the body and a hand-forged
  witness token are rejected. It is the only route to SIMD according to `docs/RULES.md`.
- Done: `rsm_media::webm`, the demuxer. It reads headers, tracks (VP8, VP9, AV1, Opus, Vorbis; encrypted or compressed ones
  are flagged), simple blocks and block groups, Xiph, fixed and EBML lacing, `DiscardPadding`, segments and clusters of
  unknown size, and seeks via `Cues` or by walking clusters. It has 6000 mutated variants with a fixed seed and reads the
  real files in the `RSM_WEBM_MUESTRAS` folder if it exists. The media process does not use it yet.
- Done: Opus in the `rsm-codecs` crate (`#![forbid(unsafe_code)]`, no runtime dependencies). It includes the SILK layer in
  the specification's exact fixed point with its resampling to 48 kHz, the CELT layer in floating point, the hybrid modes,
  redundancy, mode transitions and packet loss concealment. The RFC 8251 corrections are applied. It also reads `OpusHead`
  and decodes multistream (family 1, up to 8 channels): Media Foundation does not decode the 5.1 used by Wikimedia Commons.
  - Conformance: the 12 official RFC 8251 vectors, read from the `RSM_OPUS_VECTORES` folder. The final range decoder state
    matches on every packet. Quality is 99.2-100 in stereo and 96-99.8 in mono, measured with the same metric as the RFC's
    comparison tool, rewritten in the tests. The RFC recommends more than 90 at 48 kHz.
  - Hostile input: 40,000 random packets with every TOC configuration, and all packets from the vectors mutated or
    truncated, with overflow checks (dev profile), no panics and no non-finite samples.
  - Performance: `cargo run --release -p rsm-codecs --example medir_codecs -- <archivo.webm> audio` demuxes and decodes
    within the measured time, like `decodeAudioData`. With the 5.1 soundtrack of Big Buck Bunny (Wikimedia Commons, 634 s,
    4 streams) and five rounds interleaved with Chrome on the same loaded machine: median of 212x real time per second of
    CPU, against 180x for Chrome (libopus).
  - The numeric tables (`silk_tables.rs` and `celt_tables.rs`) are generated from the text of RFC 6716 (section 4 and its
    reference implementation, which the RFC declares normative). They are specification data; all the code is our own.
    Their header carries the exact provenance and the BSD license notice of that implementation; they are on the list of
    third-party data in `docs/RULES.md`.
  - The conformance test prints `SUITE codec-opus vectores N` (vector and number of channels that pass) for
    `pruebas/minimos.txt`.
- In progress: VP9 profile 0 (8-bit, 4:2:0) in `rsm-codecs`, written from the specification document (v0.7); each table in
  `vp9/tables.rs` states the section it comes from. Superframes (annex B), the three references with scaling, tiles,
  segmentation, probability adaptation, motion vectors from the previous video frame, and loop filter.
  - Conformance: the 303 official VP9 profile 0 vectors (WebM and IVF, `RSM_VP9_VECTORES` folder) match bit for bit, by
    MD5 of each video frame computed with CNG; including reference scaling, sizes from 2 to 19200 pixels and SVC with three
    spatial layers (like libvpx, the last visible video frame of a superframe is shown). It prints
    `SUITE codec-vp9 vectores N`.
  - Hostile input: 3000 random packets (half with a valid key frame header) and three vectors with flipped bits over 20
    rounds, no panics.
  - Performance (in progress; volcano 1080p, CPU per video frame, minimum of several interleaved passes pinned to a P-core
    with the machine loaded by other agents): from 89 ms in the direct version of the specification to about 7.5 ms with
    the earlier work and to about 6.7 ms now (7.76 → 6.72 in the same batch; the medians, 9.4 → 7.2). Chrome spends 5 ms.
    What is in place:
    - Straight-line 1D transforms (`vp9/txfm.rs`) and their eight-column AVX2 version (`dsp/txfm_x8.rs`), generated by
      symbolically executing the specification's process (in 32 bits it is identical because 8.7.2 limits values to 16
      bits; a comparison against the scalar version proves it). The DC-only case and adding the residual to the
      destination are done in SIMD (`dsp/kernels.rs`).
    - Inter prediction (`dsp/mc.rs`): one AVX2 call per block and reference for the horizontal filter, the vertical one,
      both, or the copy, with no intermediate buffer. Blocks 4, 8 and 16 wide carry two rows per register
      (`[R(j) | R(j+1)]`): interleaving it with the next one yields the pairs of two output rows at once, and each pair
      serves four. Widths 32 and 64 go in 32-column strips with a ring of pairs. It is exact: `pmaddubsw` over pairs of
      taps with the shifted sum, verified against the table. In isolation, 3 to 3.5 times faster than before (4x4: from
      5.4 to 1.6 ns per sample; 64x64: from 0.50 to 0.18). Compound prediction averages with `pavgb`.
    - Loop filter: as soon as a superblock row is decoded, the previous one is filtered, with the samples still in cache
      (intra prediction for the next row needs the last unfiltered row, which is why it runs one behind). What gets
      filtered comes from a table per 8x8 block of the plane: one lookup decides the block edge and the 4-sample interior.
      The kernel (`dsp/lf16.rs`) does two 8-sample segments per call in 8-bit lanes, each segment with its own thresholds
      and size. It is exact: the decisions and the narrow filter fit in 8-bit saturating arithmetic, and the file header
      explains why. The vertical edges of a 16-row strip are transposed only once when there are many of them.
    - Parsing: coefficient neighbour tables, fully precomputed Pareto probabilities, a boolean decoder that reads 8 bytes
      at a time. Video frames and mode info are reused (the previous video frame's info is swapped, not copied).
    - Profile of the current state (sampling with names and lines): symbol parsing ~25 % (coefficients ~11 %, candidate
      vectors ~6 %), loop filter ~25 % (kernels ~15 %, decisions ~7 %), inter prediction ~25 % (filters ~18 %),
      reconstruction ~6 %, the rest (allocations, edge copying) ~5 %. The gap with Chrome (~1.7 ms) is split between
      parsing and loop filter; interpolation is no longer the heaviest part.
- Pending: optimizing VP9, VP8, Vorbis, integration into the "strict" profile, and the DXVA path.
