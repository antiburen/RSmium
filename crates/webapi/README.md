# rsm-webapi

Web API for scripts: DOM, Shadow DOM, custom elements, events, event loop, CSSOM, fetch, XHR,
streams, workers, messaging, WebSocket, EventSource, IndexedDB, Canvas 2D, MSE, forms and
storage. It joins `rsm-js` with `rsm-dom`. It is the facade: only `Window`, the worker
thread and the table of area hooks live here (`window.rs`, `worker_thread.rs`). The core is in
`rsm-webapi-core`; WebGL, 2D canvas, IndexedDB, media and WebCrypto in `rsm-webapi-webgl`, `-canvas`, `-idb`, `-media` and
`-crypto`; the `Host` trait and the canvas and WebGL contracts in `rsm-webapi-host`. This crate
re-exports all of it under the same names.

## Allowed dependencies
`rsm-url`, `rsm-dom`, `rsm-html`, `rsm-css`, `rsm-js`, `rsm-webapi-host`, `rsm-webapi-core` and the
areas (in tests also `rsm-idb`, `rsm-webgl`, `rsm-webgl-gpu`, `rsm-sys`). No networking, processes or
layout: the embedder provides them through the `Host` trait.

## Public interface
`Window` (the context of a page: `eval`, tasks, timers, `swap_tree`, `control_state`),
`Host` (what it asks of the embedder), `WindowOptions`, workers and `limits`.

## Security invariants
- Scripts are hostile: limits on nodes, depth, listeners, timers, tasks, workers and
  message queues (`rsm-webapi-core`, `src/limits.rs`).
- CSP (`webapi-core/src/csp.rs`), tainting of cross-origin canvases and realms: each window only
  recognizes the objects of its own realm as its own.
- Structured cloning (`webapi-core/src/message.rs`) validates what it receives from other documents and workers.
- Areas keep their state in their own types (`ObjData::Area`, accessed by exact type): an object from one
  area never passes through another (`tests/areas.rs`). The hook table is set once and is not visible to JavaScript.

## How to test
`cargo test -p rsm-webapi` (per-area tests in `tests/`). WPT: `cargo x suites --solo wpt-webapi`
with `RSM_WPT_DIR` (per-folder minimums in `pruebas/minimos.txt`). Smoke: `-p rsm-webapi --test dom`.

## Key files
`src/window.rs` (`Window` and the `AREAS` table), `src/worker_thread.rs`, `src/plugins.rs`
(`navigator.plugins` and `mimeTypes`: Chrome's 5 PDF entries if the viewer is enabled; registered through
`areas`). For the core and the areas, see their crate sheets.
Proposed split of this crate: `docs/CRATE-SPLIT.md`.
