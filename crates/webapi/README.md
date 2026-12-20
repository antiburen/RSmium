# rsm-webapi

API web para scripts: DOM, Shadow DOM, custom elements, eventos, bucle de eventos, CSSOM, fetch, XHR,
streams, workers, mensajes, WebSocket, EventSource, IndexedDB, Canvas 2D, MSE, formularios y
almacenamiento. Une `rsm-js` con `rsm-dom`. Es la fachada: aqui solo estan `Window`, el hilo de los
workers y la tabla de enganches de las areas (`window.rs`, `worker_thread.rs`). El nucleo esta en
`rsm-webapi-core`; WebGL, IndexedDB, medios y WebCrypto en `rsm-webapi-webgl`, `-idb`, `-media` y
`-crypto`; el rasgo `Host` y los contratos del lienzo y de WebGL en `rsm-webapi-host`. Este crate lo
reexporta todo con los mismos nombres.

## Dependencias permitidas
`rsm-url`, `rsm-dom`, `rsm-html`, `rsm-css`, `rsm-js`, `rsm-webapi-host`, `rsm-webapi-core` y las cuatro
areas (en pruebas tambien `rsm-idb`, `rsm-webgl`, `rsm-webgl-gpu`, `rsm-sys`). Nada de red, procesos ni
layout: lo da el integrador por el trait `Host`.

## Interfaz publica
`Window` (contexto de una pagina: `eval`, tareas, temporizadores, `swap_tree`, `control_state`),
`Host` (lo que pide al integrador), `WindowOptions`, workers y `limits`.

## Invariantes de seguridad
- Los scripts son hostiles: limites de nodos, profundidad, oyentes, temporizadores, tareas, workers y
  colas de mensajes (`rsm-webapi-core`, `src/limits.rs`).
- CSP (`webapi-core/src/csp.rs`), contaminacion de lienzos de otro origen y realms: cada ventana solo
  reconoce como suyos los objetos de su realm.
- El clonado estructurado (`webapi-core/src/message.rs`) valida lo que recibe de otros documentos y workers.
- Las areas guardan su estado con tipos propios (`ObjData::Area`, acceso por tipo exacto): un objeto de un
  area nunca pasa por otra (`tests/areas.rs`). La tabla de enganches se pone una vez y no la ve JavaScript.

## Como probarlo
`cargo test -p rsm-webapi` (pruebas por area en `tests/`). WPT: `cargo x suites --solo wpt-webapi`
con `RSM_WPT_DIR` (minimos por carpeta en `pruebas/minimos.txt`). Humo: `-p rsm-webapi --test dom`.

## Archivos clave
`src/window.rs` (`Window` y la tabla `AREAS`), `src/worker_thread.rs`, `src/plugins.rs`
(`navigator.plugins` y `mimeTypes`: las 5 entradas de PDF de Chrome si el visor esta activado; se registra
por `areas`). Del nucleo y las areas, ver sus fichas.
Propuesta de division del crate: `docs/DIVISION-DE-CRATES.md`.
