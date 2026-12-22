# rsm-webapi-core

Core of the web API for scripts: DOM and Shadow DOM, custom elements, events and event loop,
CSSOM, forms, fetch, XHR, streams, WebSocket, EventSource, storage, canvas surfaces, workers,
messaging and the installation of a window's global object (`global.rs`). Split out of `rsm-webapi`
(docs/CRATE-SPLIT.md); embedders keep using the `rsm-webapi` facade.

## Allowed dependencies
`rsm-url`, `rsm-dom`, `rsm-html`, `rsm-css`, `rsm-js`, `rsm-idb`, `rsm-crypto`, `rsm-shmem`, `rsm-webapi-host`,
`rsm-strings` (validation messages in the interface language).

## Public interface
Re-exported by `rsm-webapi`. Whatever is marked `#[doc(hidden)]` is internal to rsm-webapi (used by the areas and the
facade).

## Security invariants
- A window of another document is only reachable as the standard's cross-origin `WindowProxy` and `Location`, built in
  `src/frames.rs` by code evaluated before any page script and using only what it saved then; the browser process decides
  which window a reference means.
- Scripts are hostile: limits in `src/limits.rs`; CSP in `src/csp.rs`; structured cloning that
  validates what it receives in `src/message.rs`. `SharedArrayBuffer` and WebAssembly objects only travel within
  the agent cluster (the window and its dedicated workers): `message.rs` (another process, disk) rejects them.
- The areas (WebGL, 2D canvas, IndexedDB, media, WebCrypto) keep their state in `ObjData::Area`, which can only be read with its
  exact type (`ObjData::area::<T>`), giving the same error as before if it is not. The core calls them through the
  table in `src/areas.rs`, which is set only once when the first window is created and is not reachable from
  JavaScript; hooks that receive `&ObjData` do not touch `cx.s` or call back into JavaScript.

## How to test
`cargo test -p rsm-webapi-core` (unit tests). The rest, through the facade: `cargo test -p rsm-webapi`, the
`wpt-webapi` and `wpt-engine` suites.

## Key files
`src/cx.rs`, `src/obj.rs`, `src/areas.rs`, `src/global.rs`, `src/bind.rs`, `src/events.rs`,
`src/eventloop.rs`, `src/node.rs`, `src/element.rs`, `src/forms.rs`, `src/net.rs`, `src/worker.rs`,
`src/message.rs`, `src/canvas.rs`, `src/window_api.rs`, `src/frames.rs`. In-house JavaScript: `*.js` in `src/`.
