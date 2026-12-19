# rsm-canvas

Rasterizador del lienzo 2D sobre `rsm-gfx`: ejecuta las ordenes de dibujo (`DrawOp`) que `rsm-webapi` le
pasa por `CanvasBackend` para `CanvasRenderingContext2D`, `OffscreenCanvas` e `ImageBitmap`, y decodifica
imagenes para ellos. Salio de `rsm-engine` (`src/canvas2d.rs`, docs/DIVISION-DE-CRATES.md); el motor lo usa
como `crate::canvas2d`.

## Dependencias permitidas
`rsm-gfx`, `rsm-image`, `rsm-text`, `rsm-webapi-host`. Prohibido llegar, ni indirectamente, a JavaScript,
a la API web ni a la red (`prohibido rsm-canvas` en `pruebas/capas.txt`).

## Interfaz publica
Ninguna para integradores: `canvas2d` (`CanvasKit`, `GfxCanvas`, `decode`, `image_of`) es interno del motor.

## Invariantes de seguridad
- Solo rasteriza: la contaminacion de origen y el ruido contra huellas los decide `rsm-webapi`.
- Limites propios contra ordenes hostiles: `MAX_TILES` (16 384 baldosas) y `MAX_SIGMA` (100, desenfoque).

## Como probarlo
Por `rsm-engine` y `rsm-webapi` (pruebas del lienzo) y la suite `wpt-engine`.

## Archivos clave
`src/canvas2d.rs`.
