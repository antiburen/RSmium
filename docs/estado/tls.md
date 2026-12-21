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
- `TlsStream` no es `Send` mientras AES siga sobre CNG (`AesEcb`); hace falta antes de la fase 3 (HTTP/2 mueve el flujo a otro
  hilo): AES propio o `Send` en `rsm-sys`.
