# rsm-webapi-crypto

WebCrypto for scripts: `crypto.subtle` and `CryptoKey` on top of `rsm-crypto`. Split out of `rsm-webapi` (docs/CRATE-SPLIT.md): the core
(`rsm-webapi-core`) calls it through its hooks (`areas.rs`) and the `rsm-webapi` facade registers and
re-exports it.

## Allowed dependencies
`rsm-crypto`, `rsm-js`, `rsm-webapi-core`.

## Public interface
None for embedders: whatever is marked `#[doc(hidden)]` is internal to rsm-webapi.

## Security invariants
- Its state lives in `ObjData::Area` with the area's own types: an object from another area, of another type or a
  plain object gives the same error as always (`crates/webapi/tests/areas.rs`).
- A key's material is wiped when its last reference is dropped; secure contexts only.

## How to test
Through the facade: `cargo test -p rsm-webapi` (`tests/window.rs`, `tests/areas.rs`) and the `wpt-engine` suite (`WebCryptoAPI`).

## Key files
`src/subtle.rs`.
