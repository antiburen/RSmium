# rsm-net

Red del navegador: HTTP/1.1 y HTTP/2 sobre TLS, cookies, cache, HSTS, CORS, WebSocket y la
politica de privacidad.

## Dependencias permitidas
`rsm-sys` (sockets TLS), `rsm-codec` (descompresion), `rsm-url`.

## Interfaz publica
- `Client` (con `Config` y `Proxy`), `Request`, `Client::fetch` y los `Event` de cada `Fetch`.
- `cookies`, `cache`, `hsts`, `headers`, `ClearFilter` (borrar datos).
- `ws`: cliente WebSocket (`WebSocket`, `WsController`).

## Invariantes de seguridad
- Solo hace las peticiones que pide el integrador; HTTPS primero, HSTS, contenido mixto bloqueado.
- Cookies de terceros bloqueadas; proteccion de red local sobre la IP resuelta, no sobre el nombre.
- La validacion de certificados nunca se desactiva. Respuestas y tramas son hostiles: limites en
  cabeceras, cuerpos, ventanas de HTTP/2 y mensajes de WebSocket.

## Como probarlo
`cargo test -p rsm-net`. Las pruebas usan servidores en 127.0.0.1 (`tests/local.rs`); `tests/internet.rs`
sale a la red. Humo: `-p rsm-net --test local`.

## Archivos clave
`src/fetch.rs`, `src/h1.rs`, `src/h2/`, `src/cookies.rs`, `src/cache.rs`, `src/policy.rs`, `src/ws.rs`,
`src/wsframe.rs`.
