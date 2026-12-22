# rsm-idb

Browser-side IndexedDB: the standard's keys and ranges, a validated message format, an engine with
transactions, cursors and versions, and an encrypted on-disk log with compaction and quotas.

## Allowed dependencies
`rsm-codec`.

## Public interface
- `tlv`: stream of lists between renderer and browser (and the log format).
- `key`: `Key`, `KeyPath`, `Range` and the standard's comparison.
- `engine`: `Backend`, `Client`, `Extractor`/`Injector` (provided by `rsm-webapi`), `OriginKey`, `Quota`. The
  browser bounds undelivered output with `set_output_limit`, `set_backlog`, `resumable` and `resume`: over the
  limit a renderer's reads wait in their transaction's queue.
- `disk`: per-origin log with atomic writes.

## Security invariants
- Everything that comes from the renderer is hostile: identifiers, scopes, modes and sizes are validated; a
  malformed message gets the renderer killed (the browser decides).
- The partition and the origin are set by the browser, never by the renderer. Per-origin and total quotas.

## How to test
`cargo test -p rsm-idb`; the full API is tested in `rsm-webapi` (`crates/webapi/tests/idb.rs` and the
`wpt-webapi IndexedDB` suite) and end to end in `rsmium --test idb`.

## Key files
`src/engine.rs`, `src/tlv.rs`, `src/key.rs`, `src/disk.rs`.
