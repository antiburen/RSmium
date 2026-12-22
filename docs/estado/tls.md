# tls

Cliente TLS 1.3 propio (`rsm-tls`), en Rust seguro sobre `rsm_crypto::prim` y `rsm_crypto::x509`. No se usa para navegar:
`rsm-net` lo tiene detras de `Config::own_tls13`, apagado, y nada del navegador lo enciende (fase 3, pendiente de la
revision de seguridad).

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
- Hecho despues: los modos AES de WebCrypto van tambien sobre el AES propio (ver [crypto](crypto.md)).

## Fase 3: en `rsm-net` detras de un interruptor apagado
- `Config::own_tls13` (por defecto `false`): HTTPS y WebSocket negocian con `rsm-tls`. Solo se vuelve a Schannel, en una
  conexion TCP nueva, si el servidor solo habla TLS 1.2 (`Tls12Only` o alerta `protocol_version`); un error de
  certificado, una marca de rebaja o cualquier otro fallo es definitivo. Schannel tambien negocia TLS 1.3, asi que forzar
  la vuelta no rebaja el protocolo por debajo de lo de hoy.
- Certificados: la cadena de Windows (`rsm_sys::tls::verify_chain`, las mismas reglas y la misma revocacion con fallo suave
  que con Schannel) y ademas `check_leaf` de Chrome. Los errores salen con el mismo tipo y los datos de la hoja que con
  Schannel; la informacion de la conexion (version, suite, ALPN, cadena, revocacion) tiene el mismo formato.
- HTTP/2 funciona sobre el `TlsStream` propio (es `Send`). ClientHello generico, sin imitar a Chrome.
- Pruebas en 127.0.0.1 (`crates/net/tests/tls_propio*.rs`): peticion completa, errores de certificado tipados (nombre,
  caducado, CA desconocida con la cadena de Windows), servidores hostiles sin vuelta a Schannel y vuelta solo con TLS 1.2.
  Contra Internet (`#[ignore]`): cinco sitios con HTTP/2 y un nombre que no coincide (IP literal de un servidor de TLS 1.3).
- Medida (2026-12-22, 100 dominios publicos muy conocidos, sin Google; un handshake sin HTTP con cada cliente, dos rondas
  alternando el orden y la mejor de cada uno): 92 con TLS 1.3 propio, 6 de TLS 1.2 que volvieron a Schannel bien, 1 sin DNS
  para ninguno y 1 fallo solo del propio: un servidor de TLS 1.2 que contesta `handshake_failure` porque no ve ninguna suite
  de TLS 1.2 en el ClientHello (no hay vuelta a Schannel con esa alerta). ALPN igual en todos (h2 en 88 de 92). Mediana del
  handshake 244 ms el propio y 213 ms Schannel (p90: 418 y 393 ms).
- Decidido: el ClientHello ofrece tambien suites de TLS 1.2 (`hello::TLS12_SUITES`, detras de las de 1.3) y
  `ec_point_formats`, como cualquier cliente que tambien habla 1.2. Un servidor de solo TLS 1.2 contesta con un ServerHello
  de 1.2 (`Tls12Only` y vuelta a Schannel); un ServerHello de 1.3 con una suite de 1.2 se rechaza. Con `handshake_failure`
  nunca se vuelve: es una alerta sin autenticar y demasiado amplia.
- Segunda medida (2026-12-22, misma lista y mismo metodo, con las suites de 1.2): 92 por TLS 1.3 propio, 7 de TLS 1.2 que
  volvieron bien a Schannel (badssl.com entre ellos), 1 sin DNS, ningun fallo solo del propio. ALPN igual en todos (h2 en 88
  de 92). Mediana 112 ms el propio y 109 ms Schannel (p90: 281 y 245 ms). Los subdominios de badssl.com dan con el TLS propio
  los mismos errores de certificado que con Schannel, por la vuelta; desde esta red cortan a veces la conexion TCP (tambien
  con Schannel solo), asi que `tls_propio_badssl_vuelve_a_schannel` puede fallar por la red.

## Revision de seguridad de la fase 3 (2026-12-22)
Sin hallazgos altos: autenticacion, transcript, AEAD y AES aguantan. Arreglado, con una prueba de regresion cada uno:
- M1: un `close_notify` en el handshake (sin cifrar, inyectable) es un corte (`UnexpectedEof`); tras un `close_notify`
  `receive` rechaza lo que llegue sin guardarlo (antes el handshake podia acumular 64 MiB de basura).
- B1: la vuelta a Schannel solo con un ServerHello de TLS 1.2 sin marca de rebaja y sin HelloRetryRequest previo
  (`Tls12Only`), o con la alerta `protocol_version` sin cifrar en respuesta al primer ClientHello (`VersionRefused`). La
  misma alerta cifrada o tras un HelloRetryRequest es un error definitivo; TLS 1.2 tras un HelloRetryRequest es
  `illegal_parameter`.
- B2: `cookie` de como mucho 16 KiB (`MAX_COOKIE`) y los registros sin cifrar troceados en 2^14 (el ClientHello con cookie
  larga ya no da un registro mayor ni una longitud que da la vuelta).
- B3: la expansion de la clave AES en un arreglo fijo (sin realojar) y la copia en la pila del secreto X25519 borrada.
- B4, politica de Chrome: RSA de menos de 2048 bits rechazada en `check_leaf` (`WeakKey`); el comodin no vale sobre un
  sufijo publico de la seccion ICANN ni un TLD desconocido (`*.co.uk` no, `*.github.io` si: `rsm_url::psl::is_icann_suffix`,
  la PSL marca ahora las reglas PRIVATE; cookies y sitio siguen con la lista entera); TLSInnerPlaintext de como mucho
  2^14 + 1; un cierre TCP sin `close_notify` tras el handshake y entre registros es el fin de los datos, como en Chrome
  (`SSLClientSocketImpl` convierte `ERR_CONNECTION_CLOSED` en 0) y Schannel; a mitad de un registro sigue siendo un corte.
  `TlsStream::closed_without_notify` lo dice.
- `CaVerifier` y `WindowsVerifier` con una cadena vacia: error, no un panico.
- Pruebas que faltaban (mutantes que sobrevivian): eco del `session_id`, esquema 0x0403 con una hoja P-384, datos que cruzan
  un cambio de claves (tras el ServerHello y tras el Finished), suite cambiada tras el HelloRetryRequest, un solo CCS, CCS
  tardio sin modo de compatibilidad, CCS mal formado, extension no ofrecida (`record_size_limit`), 16 y 17 certificados,
  32 y 33 registros vacios, registro de handshake vacio, 256 KiB de handshake, registro sin cifrar de 2^14 + 1, cada bit de
  la etiqueta de GCM (completa y prefijos) y que `WindowsVerifier` aplica `check_leaf` (hoja solo con CN y caducada con un
  sistema que acepta todo).
