# rsm-cache-wire

Shared format of the Cache Storage messages between the renderer (`rsm-webapi-cache`) and the browser (`rsm-cache`):
`rsm_idb::tlv` lists with an operation code (`Call`) and its response (`Reply`). It has no engine and no disk: it exists
so that the renderer does not link the browser's engine (`prohibido rsm-renderer rsm-cache` in `pruebas/capas.txt`).

## Allowed dependencies
`rsm-idb` (only for `tlv`; see `docs/CRATE-SPLIT.md`).

## Public interface
- `Call` (renderer requests) and `Reply`/`Outcome` (browser responses), with `encode` and `decode`.
- `Request`, `Response`, `ResponseType`, `Options`, `Mode`, `Target`, `BatchOp`, `Failure`.
- Limits: `MAX_NAME`, `MAX_URL`, `MAX_HEADERS`, `MAX_HEADER_BYTES`, `MAX_BODY`, `MAX_BATCH`, `MAX_RESULTS`...

## Security invariants
- Validation is always done by the receiving side: `decode` checks shape, types, counts, lengths and characters
  (http(s) URLs without spaces or control characters, valid lowercase header names, values without line breaks).
- The browser never trusts what arrives: a `Call` that cannot be read is a violation and gets the renderer killed. The
  renderer does not trust the responses either.
- Nothing allocates memory based on a declared size: sizes are those of the data actually present.

## How to test
`cargo test -p rsm-cache-wire` (round trips, malformed messages and random bytes).

## Key files
`src/lib.rs`.
