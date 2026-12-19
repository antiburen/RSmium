# rsm-gpuproc

Proceso de GPU del navegador: el unico con el controlador del fabricante cargado. Compone cada ventana a
partir de sus pixeles en memoria compartida, decodifica video con DXVA y ejecuta WebGL sobre Direct3D 11
(`rsm-webgl-gpu`), y presenta en una superficie de composicion. Salio de `rsmium` (`src/gpu/`,
docs/DIVISION-DE-CRATES.md); `rsmium` lo reexporta como `rsmium::gpu` y lo arranca desde `main_entry`.

## Dependencias permitidas
`rsm-sys`, `rsm-media`, `rsm-protocol`, `rsm-webgl`, `rsm-webgl-gpu`. Prohibido llegar, ni
indirectamente, a red, broker, perfil, renderer, motor, API web o JavaScript (`prohibido rsm-gpuproc` en
`pruebas/capas.txt`).

## Interfaz publica
`gpu` (lo usa `rsmium`): `child_entry` y el contrato de arranque (`ARG`, `ENV`, `ENV_TEST`,
`channel_limits`).

## Invariantes de seguridad
- Corre con `rsm_sys::sandbox::gpu_config` (el sandbox del proceso de medios mas win32k, que Direct3D
  necesita; ver `docs/GPU.md`) y solo habla con el navegador. Los fotogramas de video no salen de la GPU.
- Las ordenes de WebGL llegan ya validadas por el renderer y se vuelven a comprobar al ejecutarlas.

## Como probarlo
Por `rsmium`: `cargo test -p rsmium --test gpu` (y `webgl`, `hevc`); suites de Khronos
(`webgl-khronos`, `webgl2-khronos`).

## Archivos clave
`src/gpu/mod.rs`, `src/gpu/video.rs`.
