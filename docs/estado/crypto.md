# WebCrypto

**Resumen:** `crypto.subtle` completo (W3C WebCrypto) en ventanas y workers, solo en contextos seguros, sobre las primitivas
de CNG (`rsm-sys`) y la logica de `rsm-crypto`.

Algoritmos: SHA-1/256/384/512; HMAC; AES-CBC, AES-CTR, AES-GCM (etiquetas de 32 a 128 bits, IV de cualquier longitud) y
AES-KW; PBKDF2 y HKDF; ECDSA y ECDH en P-256, P-384 y P-521; RSASSA-PKCS1-v1_5, RSA-PSS y RSA-OAEP; Ed25519 y X25519.
Operaciones: `encrypt`, `decrypt`, `sign`, `verify`, `digest`, `generateKey`, `deriveKey`, `deriveBits`, `importKey`,
`exportKey` (raw, spki, pkcs8 y jwk), `wrapKey` y `unwrapKey`. `CryptoKey` con `type`, `extractable`, `algorithm` y `usages`
(los dos ultimos, el mismo objeto en cada lectura). Los errores son los de la especificacion, en su orden. `CryptoKey` se puede
clonar (`structuredClone`, `postMessage` a workers y a otras ventanas, IndexedDB): lleva su material, como en Chrome. Fuera de
un contexto seguro no existen `crypto.subtle`, `SubtleCrypto` ni `CryptoKey`.

Todo es de CNG salvo la composicion de modos (CTR y AES-KW sobre AES-ECB, HKDF sobre HMAC, etiquetas cortas de GCM) y
Ed25519, que CNG no tiene y esta en Rust en tiempo constante (verificacion estricta, como Chrome).

Conformidad con web-platform-tests (`WebCryptoAPI`, por el motor; minimo en `pruebas/minimos.txt`): ver la cifra alli. Lo que
falla depende sobre todo del arnes y del motor de JavaScript: `ArrayBuffer.prototype.transfer` no existe aun, el arnes no
aplica las variantes `?1-1000` (`pbkdf2`, `hkdf`) y los workers del arnes agotan su plazo en los archivos largos.

## No soportado
- Puntos de curva comprimidos al importar (spki y raw de ECDSA y ECDH): `DataError`.
- `generateKey` de RSA con exponente distinto de 65537 (CNG no genera otros) y modulos que no son multiplo de 64 bits entre
  512 y 16384: `OperationError`. Importar claves con otros exponentes si funciona.
- Las operaciones son sincronas: se resuelven en la misma tarea y una generacion RSA grande bloquea la pagina mientras dura.
- Algoritmos modernos (ML-KEM, ML-DSA, AES-OCB, ChaCha20-Poly1305, SHA-3, Argon2, KMAC), Ed448 y X448, y `SubtleCrypto.supports`.
