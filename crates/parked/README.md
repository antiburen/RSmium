# rsm-parked

The opaque responses the browser keeps. A renderer gets their head and a number; the body stays here, to be given as
the answer of a service worker or stored in Cache Storage (`rsm_cache::Bodies`), never read by the page.

## Allowed dependencies
`rsm-net` (responses and body feeds), `rsm-cache` (`Bodies`, `site_of`, `PADDING_RANGE`), `rsm-idb` (`Client`,
`OriginKey`), `rsm-sys` (randomness, HMAC, AES-GCM and scratch files), `rsm-url`, `rsm-protocol`
(`pruebas/capas.txt`). Used by the broker only.

## Public interface
- `Parked` (`default`): `open` (a response that starts to arrive; `Filling::fill` reads its download), `deliver` (give
  one to a `Feeder`, with the rules of the request), `drop_page`, `profile` (the `Bodies` of a profile).
- `Owner`, `Place`, `Filled`, and `done` / `allowed` for who answers requests from them.

## Security invariants
- A number is only valid for the document that got it.
- What counts is the size plus the same padding Cache Storage charges, so that an eviction tells nothing
  `estimate()` does not. Per site first; nothing that is being read is evicted.
- Above 64 MiB of memory, bodies go to scratch files sealed with a key that only lives in memory; never in incognito.
- The interface thread never waits for the disk: the list of items never takes the lock of one, that lock is never
  held while reading or writing, and a thread of the store sends to readers and closes files.

## How to test
`cargo test -p rsm-parked` (no processes: budgets, eviction, readers, scratch files and a stalled disk).

## Key files
`src/lib.rs` (the list and its budget), `src/body.rs` (one response, its readers and the thread).
