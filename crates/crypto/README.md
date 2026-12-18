# rsm-crypto

WebCrypto (`crypto.subtle`) sin JavaScript: algoritmos registrados y su normalizacion, `CryptoKey` (tipo, `extractable`,
usos y material), formatos de claves (raw, SPKI, PKCS #8 y JWK) y las operaciones de la especificacion de W3C con sus errores
exactos. `rsm-webapi` solo convierte los valores de JavaScript y crea las promesas.

## Dependencias permitidas
`rsm-sys` (las primitivas de CNG).

## Interfaz publica
- `dictionary(op, nombre)`: algoritmo registrado y miembros de su diccionario en el orden de WebIDL; `Normalized`.
- `encrypt`, `decrypt`, `sign`, `verify`, `digest`, `generate_key`, `derive_bits`, `derive_key`, `import_key`, `export_key`,
  `wrap_key`, `unwrap_key`: los metodos de `SubtleCrypto` sobre algoritmos ya normalizados.
- `Key` (`serialize`/`deserialize` para el clonado estructurado), `KeyAlgorithm`, `Usages`, `Format`, `KeyData`, `Jwk`.
- `der`, `jwk`: lectores y escritores de DER y JWK.

## Invariantes de seguridad
- `#![forbid(unsafe_code)]`. Las primitivas son de CNG; aqui solo hay composicion de modos (AES-CTR y AES-KW sobre AES-ECB,
  HKDF sobre HMAC, etiquetas cortas de GCM sobre GCM completo), Ed25519 (CNG no lo tiene) y X25519 (el de CNG rechaza claves
  validas de RFC 7748): en tiempo constante para todo
  lo secreto (seleccion por mascaras, sin ramas ni indices dependientes de secretos; lo comprueba `seleccion_sin_ramas`).
- DER, JWK, JSON y los bytes serializados son hostiles: sin panicos, sin recursion sin tope (JSON a 16 niveles), tamanos
  acotados (`der::MAX_DER`, `jwk::MAX_JSON`).
- Las comparaciones de etiquetas y MAC son en tiempo constante. El material se sobrescribe al soltarse (`Key`, `Jwk`,
  `KeyData`, intermedios) y no se muestra en `Debug`.
- `Key::serialize` lleva el material aunque la clave no sea extraible (como Chrome, para `postMessage` e IndexedDB); al leer se
  valida como una importacion.

## Como probarlo
`cargo test -p rsm-crypto` (RFC 8032, RFC 5869, DER y JSON hostiles, serializacion); `cargo test -p rsm-sys crypto::keys`
(vectores de las primitivas). Suites externas: `cargo x suites` (`crypto-vectores`: NIST CAVP, RFC y Wycheproof) y las WPT de
`WebCryptoAPI` en `crates/engine/tests/wpt.rs`.

## Archivos clave
`src/ops.rs` (pasos comunes), `src/alg.rs` (registro), `src/aes.rs`, `src/hmac.rs`, `src/ec.rs`, `src/rsa.rs`, `src/okp.rs`,
`src/ed25519.rs` (Ed25519 y X25519), `src/ecpoint.rs` (puntos comprimidos), `src/der.rs`, `src/pkix.rs`, `src/jwk.rs`, `src/store.rs`.
