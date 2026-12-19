# rsm-webapi

API web para scripts: DOM, Shadow DOM, custom elements, eventos, bucle de eventos, CSSOM, fetch, XHR,
streams, workers, mensajes, WebSocket, EventSource, IndexedDB, Canvas 2D, MSE, formularios y
almacenamiento. Une `rsm-js` con `rsm-dom`. El rasgo `Host` y los contratos del lienzo y de WebGL con el
integrador estan en `rsm-webapi-host`, que este crate reexporta.

## Dependencias permitidas
`rsm-url`, `rsm-dom`, `rsm-html`, `rsm-css`, `rsm-js`, `rsm-idb`, `rsm-media`, `rsm-webgl`, `rsm-crypto`,
`rsm-webapi-host`. Nada de red, procesos ni
layout: lo da el integrador por el trait `Host`.

## Interfaz publica
`Window` (contexto de una pagina: `eval`, tareas, temporizadores, `swap_tree`, `control_state`),
`Host` (lo que pide al integrador), `WindowOptions`, workers y `limits`.

## Invariantes de seguridad
- Los scripts son hostiles: limites de nodos, profundidad, oyentes, temporizadores, tareas, workers y
  colas de mensajes (`src/limits.rs`).
- CSP (`src/csp.rs`), contaminacion de lienzos de otro origen y realms: cada ventana solo reconoce
  como suyos los objetos de su realm.
- El clonado estructurado (`src/message.rs`) valida lo que recibe de otros documentos y workers.

## Como probarlo
`cargo test -p rsm-webapi` (pruebas por area en `tests/`). WPT: `cargo x suites --solo wpt-webapi`
con `RSM_WPT_DIR` (minimos por carpeta en `pruebas/minimos.txt`). Humo: `-p rsm-webapi --test dom`.

## Archivos clave
`src/window.rs`, `src/window_api.rs`, `src/node.rs`, `src/element.rs`, `src/events.rs`,
`src/eventloop.rs`, `src/net.rs`, `src/worker.rs`, `src/message.rs`, `src/idb.rs` e `idb.js`,
`src/canvas.rs`, `src/canvas_style.rs`, `src/webgl.rs`, `src/forms.rs`, `src/csp.rs`. JavaScript propio: `*.js` en `src/`.
Propuesta de division del crate: `docs/DIVISION-DE-CRATES.md`.
