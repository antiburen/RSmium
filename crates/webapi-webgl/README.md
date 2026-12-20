# rsm-webapi-webgl

WebGL 1 and 2 for scripts: contexts, GL objects, extensions and their validation against the GL state in `rsm-webgl`; commands go to the embedder through `WebGlBackend`. Split out of `rsm-webapi` (docs/CRATE-SPLIT.md): the core
(`rsm-webapi-core`) calls it through its hooks (`areas.rs`) and the `rsm-webapi` facade registers and
re-exports it.

## Allowed dependencies
`rsm-dom`, `rsm-js`, `rsm-webgl`, `rsm-webapi-host`, `rsm-webapi-core`.

## Public interface
None for embedders: whatever is marked `#[doc(hidden)]` is internal to rsm-webapi.

## Security invariants
- Its state lives in `ObjData::Area` with the area's own types: an object from another area, of another type or a
  plain object gives the same error as always (`crates/webapi/tests/areas.rs`).
- Every command is validated here before being sent; the renderer does not touch the GPU. Limited fingerprinting
  surface (generic parameters, `readPixels` perturbation).

## How to test
Through the facade: `cargo test -p rsm-webapi` (`tests/webgl.rs`, `tests/webgl2.rs`, `tests/webgl_scenes.rs`) and the Khronos suites (`webgl-khronos`, `webgl2-khronos`).

## Key files
`src/webgl.rs`, `src/webgl/` (`methods`, `v2`, `exts`, `upload`, `params`).
