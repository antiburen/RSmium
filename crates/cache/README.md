# rsm-cache

Browser-side Cache Storage: caches per storage partition (top-level site and origin, set by the
browser), per-client handles, the query algorithm (URL, method and `Vary`), atomic batches (`put`, `delete`,
`addAll`), quotas shared with IndexedDB and the padding of opaque responses.

## Allowed dependencies
`rsm-sys` (CNG randomness and HMAC for the padding), `rsm-idb` (`tlv`, `Client`, `OriginKey`), `rsm-cache-wire`.
Never `rsm-js` or `rsm-webapi`; and the renderer never reaches this crate (`pruebas/capas.txt`).

## Public interface
- `Engine` (`new` in memory, `with_store` with disk): `handle` (one message from a client in its partition), or
  `start`/`resume` to run it in turns of `TURN_STEPS` steps (`busy` partitions accept nothing else; `abort_pending`),
  `clients_gone`, `clear`, `usage`, `flush`, `dirty`, `memory`, `loaded`, `set_quota`, `set_memory_budget`,
  `set_other_usage` (the shared quota).
- `Store` and `DiskStore`: one folder per partition with an index and bodies sealed by the profile's `Cipher`.
- `Quota`, `Violation`, `Entry`, `matches`, `vary_star` and the limits (`MAX_CACHES`, `MAX_ENTRIES`, `MAX_HANDLES`,
  `MAX_REPLY_BYTES`, `MAX_VARY`, `PADDING_RANGE`).

## Security invariants
- The partition is set by the browser. A handle is only valid for the client that opened it and in its partition;
  otherwise, `Violation` and the browser kills the renderer.
- The body, headers, status and URLs of an opaque response are neither stored nor returned to the renderer; it counts
  toward the quota with a padding of `[0, PADDING_RANGE)` bytes, assigned by the browser when it receives the response
  (`rsm-parked`), kept with the entry (storing the same response several times does not allow averaging); an entry
  without content gets an HMAC-SHA-256 of its URL with a random key per partition.
- Batches are atomic: a failure (type, invalid state, quota) leaves the cache as it was, and a batch that is halfway
  through its turns is never saved.
- Limits on caches, entries, handles and bytes per query response (paginated with `skip`).
- The disk is read like a hostile message: the partition is stored inside the index and each body and is checked; an
  index or body that cannot be read or does not match is treated as absent; orphaned bodies are removed on load.

## How to test
`cargo test -p rsm-cache` (no processes: queries, `Vary`, batches, quotas, partitions, foreign handles, opaque
responses, deletion and random messages).

## Key files
`src/engine.rs`, `src/query.rs`, `src/store.rs`, `src/persist.rs`.
