# rsm-webapi-canvas

2D canvas for scripts: `CanvasRenderingContext2D`, `OffscreenCanvasRenderingContext2D`, `Path2D`,
gradients, patterns, `TextMetrics`, the `ImageData`, `ImageBitmap` and `OffscreenCanvas` constructors,
`createImageBitmap`, `ImageBitmapRenderingContext` and the `HTMLCanvasElement` methods (`getContext`, `toDataURL`,
`toBlob`, `transferControlToOffscreen`). Split out of `rsm-webapi-core` (docs/CRATE-SPLIT.md): the core calls it
through its hooks (`areas.rs`) and the `rsm-webapi` facade registers it. The pixel surfaces, `ImageData`,
`ImageBitmap` and their transfer between threads stay in the core (`canvas.rs`), because workers and WebGL use them.

## Allowed dependencies
`rsm-css`, `rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`.

## Public interface
None for embedders: what is marked `#[doc(hidden)]` is internal to rsm-webapi.

## Security invariants
- The state of the 2D context and of patterns lives in `ObjData::Area` with its own types (`Ctx2D`,
  `PatternData`): an object of another area or an ordinary object gives `Illegal invocation`.
- Origin tainting: drawing a cross-origin image, pattern or canvas without CORS forever prevents reading the
  pixels (`SecurityError`). Fingerprinting: every readback carries the core's perturbation (`canvas_style`).
  Memory: the canvas budget belongs to the core (`MAX_CANVAS_BYTES`); `save()` up to `MAX_STATE_DEPTH` levels.
- The pixels come from the embedder (`CanvasBackend`), which only receives already resolved commands.

## How to test it
Through the facade and the engine: `cargo test -p rsm-webapi` (`tests/dom.rs`, `tests/areas.rs`),
`cargo test -p rsm-engine --test canvas` and the canvas WPT suites.

## Key files
`src/canvas2d.rs` (context, element, `OffscreenCanvas`, `createImageBitmap`, registration), `src/style.rs`
(colours, `font`, `filter`).
