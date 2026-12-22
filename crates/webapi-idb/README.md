# rsm-webapi-idb

IndexedDB for scripts: the API in JavaScript (`idb.js`) and its binding, through messages, to the browser's storage engine (`rsm-idb`). Split out of `rsm-webapi` (docs/CRATE-SPLIT.md): the core
(`rsm-webapi-core`) calls it through its hooks (`areas.rs`) and the `rsm-webapi` facade registers and
re-exports it.

## Allowed dependencies
`rsm-idb`, `rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`.

## Public interface
None for embedders: whatever is marked `#[doc(hidden)]` is internal to rsm-webapi.

## Security invariants
- Its state lives in `ObjData::Area` with the area's own types: an object from another area, of another type or a
  plain object gives the same error as always (`crates/webapi/tests/areas.rs`).
- Values are cloned and validated when crossing to the browser; a broken incoming stream is no longer
  listened to.

## How to test
Through the facade: `cargo test -p rsm-webapi` (`tests/idb.rs`) and the `wpt-webapi` suite (`IndexedDB`).

## Key files
`src/idb.rs`, `src/idb.js`.
