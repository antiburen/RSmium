# rsm-gpuproc

The browser's GPU process: the only one with the vendor's driver loaded. It composites each window
from its pixels in shared memory, decodes video with DXVA and runs WebGL on Direct3D 11
(`rsm-webgl-gpu`), and presents on a composition surface. Split out of `rsmium` (`src/gpu/`,
docs/CRATE-SPLIT.md); `rsmium` re-exports it as `rsmium::gpu` and starts it from `main_entry`.

## Allowed dependencies
`rsm-sys`, `rsm-media`, `rsm-protocol`, `rsm-webgl`, `rsm-webgl-gpu`. It must not reach, not even
indirectly, the network, broker, profile, renderer, engine, web API or JavaScript (`prohibido rsm-gpuproc` in
`pruebas/capas.txt`).

## Public interface
`gpu` (used by `rsmium`): `child_entry` and the startup contract (`ARG`, `ENV`, `ENV_TEST`,
`channel_limits`).

## Security invariants
- It runs with `rsm_sys::sandbox::gpu_config` (the media process sandbox plus win32k, which Direct3D
  needs; see `docs/GPU.md`) and only talks to the browser. Video frames never leave the GPU.
- WebGL commands arrive already validated by the renderer and are checked again when executed.

## How to test
Through `rsmium`: `cargo test -p rsmium --test gpu` (and `webgl`, `hevc`); Khronos suites
(`webgl-khronos`, `webgl2-khronos`).

## Key files
`src/gpu/mod.rs`, `src/gpu/video.rs`.
