# rsm-webapi-net

`fetch`, `Request`, `Response`, `Headers`, `XMLHttpRequest` y `navigator.sendBeacon` para los scripts. Salio de
`rsm-webapi-core` para dejarle sitio (docs/CRATE-SPLIT.md): el nucleo lo llama por sus enganches (`areas.rs`), la
fachada `rsm-webapi` los registra y le entrega los avisos de cada peticion. Los datos de sus objetos, las peticiones
en curso y la lectura de `data:` y `blob:` siguen en el nucleo (`net.rs`).

## Dependencias permitidas
`rsm-url`, `rsm-html`, `rsm-js`, `rsm-webapi-core`, `rsm-webapi-host`.

## Interfaz publica
Ninguna para integradores: la fachada es el unico usuario.

## Invariantes de seguridad
- CORS, cookies y politicas las decide el navegador: lo de aqui solo niega antes lo que ya se sabe prohibido
  (metodos y cabeceras prohibidos, esquemas no soportados, CSP `connect-src`).
- El cuerpo en vuelo con `keepalive` esta acotado a 64 KiB por documento.

## Como se prueba
`cargo test -p rsm-webapi` y las suites `fetch` y `xhr` de web-platform-tests.

## Archivos clave
`src/fetch.rs`.
