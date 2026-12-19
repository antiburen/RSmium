# rsm-webapi-host

Contratos de la API web con el integrador, sin JavaScript: el rasgo `Host` (layout, estilos computados,
red, almacenamiento, marcos, medios, reloj, dialogos...) y sus tipos; el del lienzo 2D (`CanvasBackend`,
comandos, mapas de bits, trazados con `Path2D`); y el de WebGL con el proceso de GPU (`WebGlBackend`,
`RemoteGl`). Salio de `rsm-webapi` (docs/DIVISION-DE-CRATES.md); los integradores siguen usando
`rsm-webapi`, que lo reexporta todo con los mismos nombres.

## Dependencias permitidas
`rsm-dom`, `rsm-css`, `rsm-webgl`.

## Interfaz publica
La de `rsm-webapi` para estos tipos (`Host`, `CanvasBackend`, `WebGlBackend`, `RemoteGl`...); lo marcado
`#[doc(hidden)]` es interno de rsm-webapi.

## Invariantes de seguridad
- Lo que llega del integrador o del proceso de GPU se comprueba: `RemoteGl` descarta respuestas con un
  tamano que no es el pedido.
- Los trazados del lienzo estan acotados (`MAX_PATH_POINTS`): un script no puede crecerlos sin limite.

## Como probarlo
No tiene pruebas propias: lo prueban `cargo test -p rsm-webapi` (lienzo y WebGL), `rsm-engine` y las
suites WPT y Khronos.

## Archivos clave
`src/host.rs`, `src/canvas_api.rs`, `src/canvas_path.rs`, `src/gl_backend.rs`.
