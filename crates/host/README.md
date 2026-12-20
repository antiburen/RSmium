# rsm-host

Broker del navegador: orquesta los renderers (uno por sitio) y los procesos de medios y de GPU, hace de
intermediario de red (cookies, CORS, politicas), y gestiona marcos, puertos, sockets, fuentes, WebGL,
almacenamiento e IndexedDB del navegador (`idb`). Salio de `rsmium` (`src/host/`, `src/idb.rs`,
`src/inbox.rs`; docs/DIVISION-DE-CRATES.md); `rsmium` lo reexporta como `rsmium::host`, `rsmium::idb` y
`rsmium::inbox`.

## Dependencias permitidas
`rsm-sys`, `rsm-url`, `rsm-net`, `rsm-protocol`, `rsm-media`, `rsm-idb`, `rsm-gfx`, `rsm-text`,
`rsm-webgl`, `rsm-webapi` (solo `validate_message` y el extractor e inyector de IndexedDB), `rsm-strings`,
`rsm-profile`, y los contratos de arranque de `rsm-mediaproc` y `rsm-gpuproc`. Prohibido llegar, ni
indirectamente, al renderer o al motor de paginas (`prohibido rsm-host` en `pruebas/capas.txt`).

## Interfaz publica
`host` (el `Host` del navegador y sus tipos), `idb` (`IdbHub`) e `inbox`, para `rsmium`.

## Invariantes de seguridad
- Todo lo que llega de un renderer se valida antes de usarlo (mensajes, URL, permisos); un mensaje no
  permitido cierra el renderer (`GoneReason::Killed`).
- La red solo sale del broker; los renderers piden y el broker decide (origen, cookies, CORS).
- Los ganchos de prueba (`pruebas`) solo existen con esa feature, que solo activan las pruebas de
  `rsmium`; el binario normal no los lleva.

## Como probarlo
`cargo test -p rsm-host`; el broker entero, por `rsmium`: `cargo test -p rsmium` (`frames`, `processes`,
`idb`, `media`, `gpu`, `webgl`...).

## Archivos clave
`src/host/mod.rs` (procesos y paginas), `src/frames.rs` (marcos, puertos, acceso al almacenamiento),
`src/network/` (intermediario de red, sockets, scripts), `src/playback/` (medios y mezcla),
`src/graphics/` (GPU, WebGL, vsync), `src/embed.rs`, `src/idb.rs`, `src/inbox.rs`. Los modulos
publicos siguen en sus rutas de siempre (`host::gpu`, `host::media`, `host::broker`...).
