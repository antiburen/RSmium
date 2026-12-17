# rsmium (crates/browser)

La aplicacion: ventana e interfaz, pestanas, omnibox, perfil, descargas, contrasenas, intermediario de
red y orquestacion de procesos (renderers por sitio en sandbox y procesos de medios).

## Dependencias permitidas
Todas las del workspace que necesite (`rsm-sys`, `rsm-net`, `rsm-protocol`, `rsm-engine`...). Es la
unica que habla con el sistema y con la red a la vez. El codigo del renderer (`src/renderer/`) solo
usa el motor y el protocolo.

## Interfaz publica
Binario `rsmium`. Modulos: `app` (ventana e interfaz), `host` (renderers, marcos, puertos, sockets,
IndexedDB, medios), `renderer` (proceso renderer), `media` (proceso de medios), `profile`, `storage`,
`passwords`, `downloads`.

## Invariantes de seguridad
- Cada mensaje del renderer es hostil: se valida forma y pertenencia (pagina, documento, peticion);
  hablar en nombre de otra pagina expulsa al renderer.
- El navegador fija origen, sitio de nivel superior y aislamiento; aplica la politica de incrustacion
  (`host/embed.rs`) y la de cookies y red local.
- Los procesos se lanzan solo por `rsm_sys::sandbox::launch`.

## Como probarlo
`cargo test -p rsmium` (procesos reales: `tests/processes.rs`, `frames.rs`, `idb.rs`, `media.rs`,
`autofill.rs`). Humo: `-p rsmium --test processes`. Servidores de prueba solo en 127.0.0.1.

## Archivos clave
`src/host/mod.rs`, `src/host/frames.rs`, `src/host/broker.rs`, `src/host/embed.rs`, `src/renderer/`,
`src/app/mod.rs`, `src/app/window.rs`, `src/profile.rs`.
