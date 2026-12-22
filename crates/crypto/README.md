# rsm-crypto

WebCrypto (`crypto.subtle`) without JavaScript: registered algorithms and their normalization, `CryptoKey` (type, `extractable`,
usages and material), key formats (raw, SPKI, PKCS #8 and JWK) and the operations of the W3C specification with their exact
errors. `rsm-webapi` only converts the JavaScript values and creates the promises.

## Allowed dependencies
`rsm-sys` (the CNG primitives).

## Public interface
- `dictionary(op, nombre)`: registered algorithm and the members of its dictionary in WebIDL order; `Normalized`.
- `encrypt`, `decrypt`, `sign`, `verify`, `digest`, `generate_key`, `derive_bits`, `derive_key`, `import_key`, `export_key`,
  `wrap_key`, `unwrap_key`: the `SubtleCrypto` methods on already-normalized algorithms.
- `Key` (`serialize`/`deserialize` for structured cloning), `KeyAlgorithm`, `Usages`, `Format`, `KeyData`, `Jwk`.
- `der`, `jwk`: DER and JWK readers and writers.

## Security invariants
- `#![forbid(unsafe_code)]`. The primitives come from CNG; here there is only mode composition (AES-CTR and AES-KW on top of AES-ECB,
  HKDF on top of HMAC, short GCM tags on top of full GCM), Ed25519 (CNG does not have it) and X25519 (the CNG one rejects valid
  RFC 7748 keys): constant-time for everything
  secret (selection by masks, no branches or indices that depend on secrets; checked by `seleccion_sin_ramas`).
- DER, JWK, JSON and serialized bytes are hostile: no panics, no unbounded recursion (JSON capped at 16 levels), bounded
  sizes (`der::MAX_DER`, `jwk::MAX_JSON`).
- Tag and MAC comparisons are constant-time. Key material is overwritten when dropped (`Key`, `Jwk`,
  `KeyData`, intermediates) and is not shown in `Debug`.
- `Key::serialize` carries the material even if the key is not extractable (like Chrome, for `postMessage` and IndexedDB); on
  reading it is validated like an import.

## How to test
`cargo test -p rsm-crypto` (RFC 8032, RFC 5869, hostile DER and JSON, serialization); `cargo test -p rsm-sys crypto::keys`
(primitive vectors). External suites: `cargo x suites` (`crypto-vectores`: NIST CAVP, RFCs and Wycheproof) and the
`WebCryptoAPI` WPT in `crates/engine/tests/wpt.rs`.

## Key files
`src/ops.rs` (common steps), `src/alg.rs` (registry), `src/aes.rs`, `src/hmac.rs`, `src/ec.rs`, `src/rsa.rs`, `src/okp.rs`,
`src/ed25519.rs` (Ed25519 and X25519), `src/ecpoint.rs` (compressed points), `src/der.rs`, `src/pkix.rs`, `src/jwk.rs`, `src/store.rs`.
