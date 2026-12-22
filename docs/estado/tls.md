# tls

Cliente TLS 1.3 propio (`rsm-tls`), en Rust seguro sobre `rsm_crypto::prim` y `rsm_crypto::x509`. Todavia no se usa para
navegar: `rsm-net` sigue con Schannel hasta la fase 3 (detras de un interruptor, con Schannel de respaldo para TLS 1.2).

## Hecho (fase 2)
- Capa de registros (limites de RFC 8446, relleno, numeros de secuencia sin vuelta), programa de claves, transcript con
  HelloRetryRequest, ClientHello propio (SNI salvo IP literal, solo TLS 1.3, X25519/P-256/P-384, firmas en el orden de
  Chrome, ALPN, `psk_dhe_ke`, modo de compatibilidad) y lectura estricta de todo lo que contesta el servidor.
- Suites TLS_AES_128_GCM_SHA256, TLS_AES_256_GCM_SHA384 y TLS_CHACHA20_POLY1305_SHA256; CertificateVerify ECDSA P-256/P-384 y
  RSA-PSS; peticion de certificado contestada con un Certificate vacio; KeyUpdate en los dos sentidos; tickets leidos y
  descartados; `close_notify`.
- Pruebas: trazas completas de RFC 8448 (secciones 3, 5 y 7) byte a byte; servidor de prueba propio en 127.0.0.1 con fallos
  a proposito (firma o Finished malos, extensiones no ofrecidas, ALPN ajeno, dos HelloRetryRequest, TLS 1.2 con y sin marca de
  rebaja, registros enormes, CCS tardio, rafagas de tickets, certificados de otro nombre, caducados o de otra CA, lecturas con
  plazos que vencen a mitad de registro); mutaciones deterministas de los analizadores.

## No soportado
- 0-RTT y reanudacion (los tickets se descartan), certificado de cliente, TLS 1.2 (lo hace Schannel), firmas PKCS #1 v1.5 en
  CertificateVerify (prohibidas en TLS 1.3), OCSP grapado y SCT (no se ofrecen), CT y CRLSets.

## AES propio (fase 3, paso B1)
- `rsm_crypto::prim::Aes`: AES-128/192/256 bitsliced (cuatro bloques en ocho palabras de 64 bits, S-box por el circuito de
  Boyar y Peralta), en Rust seguro y en tiempo constante. AES-GCM de `prim` ya no usa CNG, asi que `Client` y `TlsStream`
  son `Send` (lo comprueba `cliente_y_flujo_son_send`).
- Pruebas: S-box completa contra su definicion en GF(2^8), FIPS 197 apendice C, SP 800-38A (ECB con las tres claves y CTR),
  contraste con el AES y el AES-GCM de CNG, y Wycheproof `aes_gcm_test.json` por `prim` (tls-aes-gcm: 133 conformes, 0 no).
- Mutaciones a mano, todas detectadas: una puerta de la S-box (AND por XOR, una entrada cambiada, un XNOR quitado), la
  expansion de clave (Rcon, RotWord, la SubWord extra de AES-256), ShiftRows al reves, xtime sin reduccion y el orden del
  contador de GCM (little-endian, empezar en 2, no avanzar).
- Rendimiento (release, un hilo, en esta maquina de desarrollo con otras pruebas en marcha, asi que con ruido): bloque AES-128
  170-245 MB/s y AES-256 95-190 MB/s; AES-128-GCM en registros de 16 KiB 100-130 MB/s y AES-256-GCM 60-77 MB/s. Basta para
  navegar; el siguiente paso de rendimiento es AES-NI y PCLMULQDQ por `rsm-arch` (B2, despues del lote 5).
- Siguiente: llevar los modos AES de WebCrypto (`crates/crypto/src/aes.rs`: CTR, CBC, KW) al AES propio para quitar `AesEcb`
  de CNG del todo.
