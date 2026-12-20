# rsm-canvas

2D canvas rasterizer on top of `rsm-gfx`: it executes the drawing commands (`DrawOp`) that `rsm-webapi` passes
to it through `CanvasBackend` for `CanvasRenderingContext2D`, `OffscreenCanvas` and `ImageBitmap`, and decodes
images for them. Split out of `rsm-engine` (`src/canvas2d.rs`, docs/CRATE-SPLIT.md); the engine uses it
as `crate::canvas2d`.

## Allowed dependencies
`rsm-gfx`, `rsm-image`, `rsm-text`, `rsm-webapi-host`. It must not reach, not even indirectly, JavaScript,
the web API or the network (`prohibido rsm-canvas` in `pruebas/capas.txt`).

## Public interface
None for embedders: `canvas2d` (`CanvasKit`, `GfxCanvas`, `decode`, `image_of`) is internal to the engine.

## Security invariants
- It only rasterizes: origin tainting and anti-fingerprinting noise are decided by `rsm-webapi`.
- Its own limits against hostile commands: `MAX_TILES` (16,384 tiles) and `MAX_SIGMA` (100, blur).

## How to test
Through `rsm-engine` and `rsm-webapi` (canvas tests) and the `wpt-engine` suite.

## Key files
`src/canvas2d.rs`.
