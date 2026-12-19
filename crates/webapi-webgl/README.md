# rsm-webapi-webgl

WebGL 1 y 2 para scripts: contextos, objetos de GL, extensiones y su validacion con el estado de GL de `rsm-webgl`; las ordenes van al integrador por `WebGlBackend`. Salio de `rsm-webapi` (docs/DIVISION-DE-CRATES.md): el nucleo
(`rsm-webapi-core`) lo llama por sus enganches (`areas.rs`) y la fachada `rsm-webapi` lo registra y lo
reexporta.

## Dependencias permitidas
`rsm-dom`, `rsm-js`, `rsm-webgl`, `rsm-webapi-host`, `rsm-webapi-core`.

## Interfaz publica
Ninguna para integradores: lo marcado `#[doc(hidden)]` es interno de rsm-webapi.

## Invariantes de seguridad
- Su estado va en `ObjData::Area` con tipos propios del area: un objeto de otra area, de otro tipo o un
  objeto corriente da el mismo error que siempre (`crates/webapi/tests/areas.rs`).
- Toda orden se valida aqui antes de enviarse; el renderer no toca la GPU. Huella digital acotada
  (parametros genericos, perturbacion de `readPixels`).

## Como probarlo
Por la fachada: `cargo test -p rsm-webapi` (`tests/webgl.rs`, `tests/webgl2.rs`, `tests/webgl_scenes.rs`) y las suites de Khronos (`webgl-khronos`, `webgl2-khronos`).

## Archivos clave
`src/webgl.rs`, `src/webgl/` (`methods`, `v2`, `exts`, `upload`, `params`).
