# rsm-webapi-host

Contracts between the web API and the embedder, without JavaScript: the `Host` trait (layout, computed styles,
networking, storage, frames, media, clock, dialogs...) and its types; the 2D canvas contract (`CanvasBackend`,
commands, bitmaps, paths with `Path2D`); and the WebGL contract with the GPU process (`WebGlBackend`,
`RemoteGl`). Split out of `rsm-webapi` (docs/CRATE-SPLIT.md); embedders keep using
`rsm-webapi`, which re-exports all of it under the same names.

## Allowed dependencies
`rsm-dom`, `rsm-css`, `rsm-webgl`.

## Public interface
That of `rsm-webapi` for these types (`Host`, `CanvasBackend`, `WebGlBackend`, `RemoteGl`...); whatever is marked
`#[doc(hidden)]` is internal to rsm-webapi.

## Security invariants
- Whatever comes from the embedder or the GPU process is checked: `RemoteGl` discards replies whose
  size is not the one requested.
- Canvas paths are bounded (`MAX_PATH_POINTS`): a script cannot grow them without limit.

## How to test
It has no tests of its own: it is tested by `cargo test -p rsm-webapi` (canvas and WebGL), `rsm-engine` and the
WPT and Khronos suites.

## Key files
`src/host.rs`, `src/canvas_api.rs`, `src/canvas_path.rs`, `src/gl_backend.rs`.
