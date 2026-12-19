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

Todo es de CNG salvo la composicion de modos (CTR y AES-KW sobre AES-ECB, HKDF sobre HMAC, etiquetas cortas de GCM),
Ed25519 (CNG no lo tiene) y X25519 (el de CNG rechaza claves publicas que RFC 7748 admite), en Rust y en tiempo constante
(verificacion estricta de Ed25519, como Chrome). Los puntos comprimidos de ECDSA y ECDH se importan (se descomprimen en Rust y
los valida CNG).

Lo costoso (generar e importar RSA, operaciones con la privada RSA, PBKDF2 con mas de 10.000 iteraciones, datos de mas de
1 MiB) se hace en un grupo de hilos para todo el renderer (la mitad de los nucleos, entre 2 y 8; como mucho 4 a la vez de
una misma ventana), que atiende las ventanas por turnos; lo demas espera en cola. Las promesas se resuelven en el hilo de la ventana, en el orden en que se pidieron. Por ventana, como mucho 4096
operaciones pendientes y 256 MiB retenidos por ellas (datos, parametros y la cota de su resultado); lo que se pase da
`OperationError`, salvo la primera pendiente de la ventana, que siempre pasa. Al cerrar la ventana se descarta lo que no empezo y los hilos tiran lo que tenian a medias. Como CNG hace
cada operacion de una vez y no se puede interrumpir, el trabajo de cada una esta acotado: claves HMAC de hasta 64 KiB
(generadas o derivadas), PBKDF2 con salida de hasta 64 KiB e iteraciones por bloques de salida hasta 2^24 (600.000
iteraciones de un bloque, lo de los gestores de contrasenas, caben de sobra) y generacion RSA hasta 8192 bits; por encima,
`OperationError`. Al importar, claves HMAC de hasta 64 KiB y datos de clave (bytes o texto de un JWK) de hasta 1 MiB; por
encima, `DataError`. Chrome no tiene estos topes.

Vectores de Wycheproof por la misma interfaz (`cargo x suites`, `crypto-vectores`): 6970 casos, todos conformes.

Conformidad con web-platform-tests (`WebCryptoAPI`, por el motor; minimo en `pruebas/minimos.txt`): ver la cifra alli. Lo que
falla depende sobre todo del arnes y del motor de JavaScript: `ArrayBuffer.prototype.transfer` no existe aun, el arnes no
aplica las variantes `?1-1000` (`pbkdf2`, `hkdf`) y los workers del arnes agotan su plazo en los archivos largos.

## No soportado
- `generateKey` de RSA con exponente distinto de 65537 (CNG no genera otros) y modulos que no son multiplo de 64 bits entre
  512 y 8192: `OperationError`. Importar claves con otros exponentes, y de hasta 16384 bits, si funciona.
- Lo barato (y, sin hilos, todo) se resuelve en la misma llamada, no en una tarea aparte como pide la especificacion: el
  resultado ya esta cuando vuelve la llamada y sus reacciones corren en el siguiente punto de control de microtareas.
- `CryptoKey` de otro realm (un marco en blanco del mismo runtime) como argumento o al clonarla: hoy `TypeError` y
  `DataCloneError`. WebIDL acepta cualquier objeto que implemente la interfaz sea cual sea su realm y Chrome acepta las claves
  de un iframe del mismo origen; se hara, con revision, cuando un sitio lo necesite. Como `this`, en cambio, una clave o un
  `SubtleCrypto` de otro realm se atienden con la ventana duena del objeto, como en el resto de interfaces.
- En workers y en documentos en blanco las operaciones se hacen en la llamada (sin hilos aparte).
- Algoritmos modernos (ML-KEM, ML-DSA, AES-OCB, ChaCha20-Poly1305, SHA-3, Argon2, KMAC), Ed448 y X448, y `SubtleCrypto.supports`.
