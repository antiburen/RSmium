# rsm-webapi-fullscreen

The Fullscreen API for scripts: `requestFullscreen`, `exitFullscreen`, `fullscreenElement`, their events and the
`webkit` names Chrome keeps. The window belongs to the browser: requests go through the host and the page changes when
its answer arrives. Split out of `rsm-webapi-core` (docs/CRATE-SPLIT.md): the core keeps the state of the document
(style matching reads it) and calls here through its hooks (`areas.rs`); the `rsm-webapi` facade registers them.

## Allowed dependencies
`rsm-dom`, `rsm-js`, `rsm-webapi-core`.

## Public interface
None for embedders: the facade is the only user.

## Security invariants
- A request needs a user gesture, which it consumes, a connected element of a supported type and a document the browser
  lets go fullscreen; the browser decides and can take the document out at any time.
- Waiting requests, exits and events are bounded.

## How to test it
`cargo test -p rsmium --test fullscreen`.

## Key files
`src/lib.rs`.
