# rsm-crypto

WebCrypto (`crypto.subtle`) without JavaScript: registered algorithms and their normalization, `CryptoKey` (type, `extractable`,
usages and material), key formats (raw, SPKI, PKCS #8 and JWK) and the operations of the W3C specification with their exact
errors. `rsm-webapi` only converts the JavaScript values and creates the promises.

It is also the cryptographic base of TLS (`prim`, `x509`): primitives behind an interface that does not depend on the operating
system, and X.509 certificates with Chrome's checks for a server leaf. RULES, rule 2: our own cryptography only lives here and in
`rsm-tls`; CNG is a temporary backend until each primitive has its own version.

## Allowed dependencies
`rsm-sys` (the CNG primitives that do not have their own version yet, and randomness) and `rsm-url` (the Public Suffix
List, for certificate wildcards in `x509::policy`).

## Public interface
- `dictionary(op, nombre)`: registered algorithm and the members of its dictionary in WebIDL order; `Normalized`.
- `encrypt`, `decrypt`, `sign`, `verify`, `digest`, `generate_key`, `derive_bits`, `derive_key`, `import_key`, `export_key`,
  `wrap_key`, `unwrap_key`: the `SubtleCrypto` methods on already-normalized algorithms.
- `Key` (`serialize`/`deserialize` for structured cloning), `KeyAlgorithm`, `Usages`, `Format`, `KeyData`, `Jwk`.
- `der`, `jwk`: DER and JWK readers and writers.
- `prim`: `HashKind`/`Hasher`/`Sha256`/`Sha512` (cloneable), `Hmac`, `hkdf_extract`, `hkdf_expand`, `hkdf_expand_label`,
  `derive_secret`, `Aes` (block cipher), `Aead` (`AeadAlg`: AES-128/256-GCM, ChaCha20-Poly1305; in place, tag apart), `X25519Key`, `EcdhKey`
  (P-256, P-384), `PublicKey::from_spki`, `verify` (`SigAlg`: ECDSA with DER signatures, RSA PKCS #1 v1.5 and PSS), `random`.
- `x509`: `Certificate::parse` (strict DER, `signed_by`), `policy::check_leaf` (name, wildcards
  never over an ICANN public suffix, dates, EKU, key usage, RSA of 2048 bits or more, critical extensions), `policy::matches_host`, `policy::validity_too_long`.

## Security invariants
- `#![forbid(unsafe_code)]`. WebCrypto's AES (CBC with PKCS #7, CTR, GCM with any IV length and short tags, AES-KW) runs on
  our own bitsliced, constant-time AES (encryption and decryption) and AES-GCM of `prim`; the rest of WebCrypto uses the CNG
  primitives with our own composition (HKDF on top of HMAC), Ed25519 (CNG does not have it) and X25519 (the CNG one rejects
  valid RFC 7748 keys). `prim` has its own SHA-2, HMAC, HKDF, ChaCha20-Poly1305, AES and AES-GCM; ECDH and the public-key
  operation of ECDSA and RSA are still CNG's. CBC padding is checked without branches on its content. Constant-time for everything secret (selection by
  masks, no branches or indices that depend on secrets; checked by `seleccion_sin_ramas` and `secretos_sin_ramas`). AEAD
  tags are checked before decrypting; a bad tag leaves the data untouched.
- Certificates and server keys are hostile: strict DER, `x509::MAX_CERT`, RSA moduli of 1024 to 8192 bits with an odd exponent
  below 2^32, P-256/P-384 points checked to be on the curve, no SHA-1 signatures.
- DER, JWK, JSON and serialized bytes are hostile: no panics, no unbounded recursion (JSON capped at 16 levels), bounded
  sizes (`der::MAX_DER`, `jwk::MAX_JSON`).
- Tag and MAC comparisons are constant-time. Key material is overwritten when dropped (`Key`, `Jwk`,
  `KeyData`, intermediates) and is not shown in `Debug`.
- `Key::serialize` carries the material even if the key is not extractable (like Chrome, for `postMessage` and IndexedDB); on
  reading it is validated like an import.

## How to test
`cargo test -p rsm-crypto` (RFC 8032, 5869, 6234/FIPS 180-4, 4231, 8439, 7748, the GCM specification, the first RFC 8448
key schedule secrets, comparison with CNG, certificates built in the test, hostile DER and JSON, serialization);
`cargo test -p rsm-sys crypto::keys` (primitive vectors). External suites: `cargo x suites` (`crypto-vectores`: Wycheproof
through WebCrypto, and the `tls-*` families through `prim`) and the `WebCryptoAPI` WPT in `crates/engine/tests/wpt.rs`.

## Key files
`src/ops.rs` (common steps), `src/alg.rs` (registry), `src/aes.rs`, `src/hmac.rs`, `src/ec.rs`, `src/rsa.rs`, `src/okp.rs`,
`src/ed25519.rs` (Ed25519 and X25519), `src/ecpoint.rs` (compressed points), `src/der.rs`, `src/pkix.rs`, `src/jwk.rs`, `src/store.rs`,
`src/prim/` (`sha2.rs`, `hkdf.rs`, `chacha.rs`, `gcm.rs`, `sig.rs`), `src/x509/` (`mod.rs`, `policy.rs`).
