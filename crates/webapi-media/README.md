# rsm-webapi-media

Media elements for scripts: `HTMLMediaElement`, `TimeRanges`, `MediaError`, text tracks and Media Source Extensions (`MediaSource`, `SourceBuffer`). Split out of `rsm-webapi` (docs/CRATE-SPLIT.md): the core
(`rsm-webapi-core`) calls it through its hooks (`areas.rs`) and the `rsm-webapi` facade registers and
re-exports it.

## Allowed dependencies
`rsm-dom`, `rsm-js`, `rsm-media`, `rsm-webapi-host`, `rsm-webapi-core`.

## Public interface
None for embedders: whatever is marked `#[doc(hidden)]` is internal to rsm-webapi.

## Security invariants
- Its state lives in `ObjData::Area` with the area's own types: an object from another area, of another type or a
  plain object gives the same error as always (`crates/webapi/tests/areas.rs`).
- Limits on `play()` promises, on tracks added by script and on MSE data.

## How to test
Through the facade: `cargo test -p rsm-webapi` (`tests/extras.rs`, `tests/areas.rs`) and the `wpt-engine` suite (`media-source`, `media-elements`).

## Key files
`src/media.rs`, `src/mse.rs`.
