# rsm-gpuhost

The browser's side of the GPU process (`rsm-gpuproc`): launching and watching it, windows composited on it, the
video it decodes, the orders of WebGL contexts, and the frame pacing. Split out of `rsm-host`
(docs/CRATE-SPLIT.md), which re-exports it as `rsm_host::host::gpu`. The WebGL contexts of the pages stay in
`rsm-host` (`src/graphics/webgl.rs`).

## Allowed dependencies
`rsm-sys`, `rsm-protocol`, `rsm-gpuproc` (its startup contract), `rsm-webgl` (the reply of a lost context),
`rsm-host-base` (`pruebas/capas.txt`). It must not reach the network, broker, profile, renderer or engine.

## Public interface
`gpu` (`GpuHost`, `GpuWindow`, `GpuConfig`, `GpuStatus`, `GlSink`, `VideoSink`) and `vsync` (`Vsync`).

## Security invariants
- What the GPU process says is validated as hostile: an answer nobody asked for, or out of order, is a violation.
- A process that stops answering or dies is given up, and after repeated crashes the GPU is not used again.
- The test hooks (`pruebas`) only exist with that feature; the normal binary does not include them.

## How to test
`cargo test -p rsm-gpuhost` (no processes: blocklist, order tables, losses); the whole path through `rsmium`:
`cargo test -p rsmium --test gpu` (and `webgl`, `hevc`, `vp9`).

## Key files
`src/gpu.rs`, `src/vsync.rs`.
