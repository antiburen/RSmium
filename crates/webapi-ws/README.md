# rsm-webapi-ws

`WebSocket` y `EventSource` para los scripts. Salio de `rsm-webapi-core` para dejarle sitio (docs/CRATE-SPLIT.md):
el nucleo lo llama por sus enganches (`areas.rs`), la fachada `rsm-webapi` los registra y le entrega los avisos de
cada conexion. Las conexiones las abre el integrador, nunca este crate; el nucleo guarda los datos de cada una.
`EventSource` esta escrito en `eventsource.js` sobre `fetch` y se crea al primer uso.

## Dependencias permitidas
`rsm-js`, `rsm-webapi-core`, `rsm-webapi-host`.

## Interfaz publica
Ninguna para integradores: la fachada es el unico usuario.

## Invariantes de seguridad
- URL, subprotocolos, contenido mixto, puertos vetados y CSP `connect-src` se comprueban antes de pedir la
  conexion; el navegador lo vuelve a comprobar: lo de aqui solo niega.
- Las conexiones vivas por documento y los bytes enviados sin salir estan acotados.
- Las funciones nativas que usa `eventsource.js` se quitan del global antes de que corra la pagina.

## Como se prueba
`cargo test -p rsm-webapi` y la suite `websockets` de `wpt-engine`.

## Archivos clave
`src/websocket.rs`, `src/eventsource.js`.
