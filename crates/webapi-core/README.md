# rsm-webapi-core

Nucleo de la API web para scripts: DOM y Shadow DOM, custom elements, eventos y bucle de eventos,
CSSOM, formularios, fetch, XHR, streams, WebSocket, EventSource, almacenamiento, lienzo 2D, workers,
mensajes y la instalacion del global de una ventana (`global.rs`). Salio de `rsm-webapi`
(docs/DIVISION-DE-CRATES.md); los integradores siguen usando la fachada `rsm-webapi`.

## Dependencias permitidas
`rsm-url`, `rsm-dom`, `rsm-html`, `rsm-css`, `rsm-js`, `rsm-idb`, `rsm-crypto`, `rsm-shmem`, `rsm-webapi-host`.

## Interfaz publica
La reexporta `rsm-webapi`. Lo marcado `#[doc(hidden)]` es interno de rsm-webapi (lo usan las areas y la
fachada).

## Invariantes de seguridad
- Los scripts son hostiles: limites en `src/limits.rs`; CSP en `src/csp.rs`; clonado estructurado que
  valida lo recibido en `src/message.rs`. `SharedArrayBuffer` y los objetos de WebAssembly solo viajan dentro
  del grupo de agentes (la ventana y sus workers dedicados): `message.rs` (otro proceso, disco) los rechaza.
- Las areas (WebGL, IndexedDB, medios, WebCrypto) guardan su estado en `ObjData::Area` y solo se lee con su
  tipo exacto (`ObjData::area::<T>`), con el mismo error que antes si no lo es. El nucleo las llama por la
  tabla de `src/areas.rs`, que se pone una sola vez al crear la primera ventana y no es accesible desde
  JavaScript; los enganches que reciben `&ObjData` no tocan `cx.s` ni vuelven a JavaScript.

## Como probarlo
`cargo test -p rsm-webapi-core` (unitarias). El resto, por la fachada: `cargo test -p rsm-webapi`, las
suites `wpt-webapi` y `wpt-engine`.

## Archivos clave
`src/cx.rs`, `src/obj.rs`, `src/areas.rs`, `src/global.rs`, `src/bind.rs`, `src/events.rs`,
`src/eventloop.rs`, `src/node.rs`, `src/element.rs`, `src/forms.rs`, `src/net.rs`, `src/worker.rs`,
`src/message.rs`, `src/canvas.rs`, `src/window_api.rs`. JavaScript propio: `*.js` en `src/`.
