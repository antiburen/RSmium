# rsm-webapi-canvas

Lienzo 2D para scripts: `CanvasRenderingContext2D`, `OffscreenCanvasRenderingContext2D`, `Path2D`,
gradientes, patrones, `TextMetrics`, los constructores de `ImageData`, `ImageBitmap` y `OffscreenCanvas`,
`createImageBitmap` y los metodos de `HTMLCanvasElement` (`getContext`, `toDataURL`, `toBlob`,
`transferControlToOffscreen`). Salio de `rsm-webapi-core` (docs/DIVISION-DE-CRATES.md): el nucleo lo llama
por sus enganches (`areas.rs`) y la fachada `rsm-webapi` lo registra. Las superficies de pixeles,
`ImageData`, `ImageBitmap` y su paso entre hilos siguen en el nucleo (`canvas.rs`), porque los usan los
workers y WebGL.

## Dependencias permitidas
`rsm-css`, `rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`.

## Interfaz publica
Ninguna para integradores: lo marcado `#[doc(hidden)]` es interno de rsm-webapi.

## Invariantes de seguridad
- El estado del contexto 2D y de los patrones va en `ObjData::Area` con tipos propios (`Ctx2D`,
  `PatternData`): un objeto de otra area o un objeto corriente da `Illegal invocation`.
- Contaminacion por origen: dibujar una imagen, patron o lienzo de otro origen sin CORS impide para siempre
  leer los pixeles (`SecurityError`). Huella digital: toda lectura lleva la perturbacion del nucleo
  (`canvas_style`). Memoria: el presupuesto de lienzos es del nucleo (`MAX_CANVAS_BYTES`); `save()` hasta
  `MAX_STATE_DEPTH` niveles.
- Los pixeles los pone el integrador (`CanvasBackend`), que solo recibe ordenes ya resueltas.

## Como probarlo
Por la fachada y el motor: `cargo test -p rsm-webapi` (`tests/dom.rs`, `tests/areas.rs`), `cargo test -p rsm-engine --test canvas` y las suites WPT del lienzo.

## Archivos clave
`src/canvas2d.rs` (contexto, elemento, `OffscreenCanvas`, `createImageBitmap`, registro), `src/style.rs`
(colores, `font`, `filter`).
