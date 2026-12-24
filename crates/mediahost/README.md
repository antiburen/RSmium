# rsm-mediahost

The browser's side of playback: the players in the media processes (`rsm-mediaproc`), the range downloads of what
they play, the mixing of the tabs' audio, and what is remembered of the GPU's formats. Split out of `rsm-host`
(docs/CRATE-SPLIT.md), which re-exports it as `rsm_host::host::{media, mixer, gpu_memory}`.

## Allowed dependencies
`rsm-sys`, `rsm-url`, `rsm-net`, `rsm-protocol`, `rsm-media`, `rsm-profile`, `rsm-mediaproc` (its startup contract
and `Shm`), `rsm-gpuhost` (video on the GPU), `rsm-host-base` (`pruebas/capas.txt`). It must not reach the broker,
renderer, engine, web API or JavaScript.

## Public interface
`media` (`MediaHub`, `MediaConfig`, `HubEvent`), `mixer` and `gpu_memory`.

## Security invariants
- One media process per renderer and isolation profile; what it says is validated as hostile.
- An opaque response is only decoded if it starts like audio or video (ORB), and documents are never decoded.
- What a renderer can make the browser keep or repeat is bounded (queued operations, restarts).

## How to test
`cargo test -p rsm-mediahost` (no processes); the whole path through `rsmium`: `cargo test -p rsmium --test media`
(and `mediapanel`, `pictureinpicture`, `hevc`, `vp9`).

## Key files
`src/media.rs` (players and processes), `src/mediastream.rs` (downloads), `src/mixer.rs`, `src/gpu_memory.rs`.
