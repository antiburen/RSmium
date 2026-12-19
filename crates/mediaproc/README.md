# rsm-mediaproc

Proceso de medios del navegador: ejecuta los decodificadores del sistema (Media Foundation) sobre datos
hostiles en un proceso aislado; recibe los bytes por IPC y devuelve metadatos, fotogramas NV12 y audio en
memoria compartida. Salio de `rsmium` (`src/media/`, docs/DIVISION-DE-CRATES.md); `rsmium` lo reexporta
como `rsmium::media` y lo arranca desde `main_entry`.

## Dependencias permitidas
`rsm-sys`, `rsm-media`, `rsm-protocol`. Prohibido llegar, ni indirectamente, a red, broker, perfil,
renderer, motor, API web o JavaScript (`prohibido rsm-mediaproc` en `pruebas/capas.txt`).

## Interfaz publica
`media` (lo usa `rsmium`): `child_entry`, el contrato de arranque (`ARG_*`, `ENV_*`, `channel_limits`) y `Shm`.

## Invariantes de seguridad
- Corre con el sandbox del renderer mas lo minimo de Media Foundation (`rsm_sys::sandbox::media_config`);
  no conoce URL, cookies ni la pagina. Si un archivo malicioso lo tumba, la pagina solo recibe un error.
- Los bytes pasan por una cache acotada; los mensajes del navegador se validan.

## Como probarlo
Por `rsmium`: `cargo test -p rsmium --test media` (y `hevc`, `processes`); suite `wpt-engine`
(`media-elements`, `media-source`).

## Archivos clave
`src/media/mod.rs`, `src/media/player.rs`, `src/media/mse.rs`, `src/media/remote.rs`, `src/media/cache.rs`.
