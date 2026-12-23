# rsm-webapi-frames

What a page sees of other windows: `parent`, `top`, `contentWindow` and `contentDocument`, the cross-origin
`WindowProxy` and `Location`, `postMessage` between windows, `window.open`, `opener`, `closed` and `close()`, and the
creation of the initial `about:blank` document of frames. Split out of `rsm-webapi-core` (docs/CRATE-SPLIT.md): the
core calls here through its hooks (`areas.rs`) and the `rsm-webapi` facade registers them. The registry of the windows
of one runtime (which window each object belongs to) stays in the core (`blank.rs`), because every platform method
consults it.

## Allowed dependencies
`rsm-dom`, `rsm-html`, `rsm-url`, `rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`.

## Public interface
None for embedders: what is marked `#[doc(hidden)]` is internal to rsm-webapi.

## Security invariants
- A window of another document is only reachable as the standard's cross-origin `WindowProxy` and `Location`, built in
  `src/frames.rs` by code evaluated before any page script and using only what it saved then; the browser process decides
  which window a reference means.
- The browser process puts the sender's origin on each message and decides who receives it, and whether a window opens:
  nothing here can choose either.
- The state of each window hangs from `Cx::frames` and only this crate reads it.

## How to test it
`cargo test -p rsm-webapi --test frames` and, with real processes, the `frames`, `windows` and `page_window` tests of
`rsmium`.

## Key files
`src/frames.rs` (other windows' objects and messages), `src/windows.rs` (`window.open` and `opener`), `src/blank.rs`
(initial blank documents).
