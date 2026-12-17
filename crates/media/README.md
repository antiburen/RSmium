# rsm-media

Lo que la reproduccion de medios no necesita del sistema: maquina de estados de `HTMLMediaElement`,
`TimeRanges`, tipos y deteccion de formatos, MP4 fragmentado (MSE), YUV a BGRA, escalado, mezcla de
audio y formato de la memoria compartida.

## Dependencias permitidas
Ninguna. Los codecs son los de Windows y viven en `rsm-sys`, en el proceso de medios.

## Interfaz publica
`element`, `ranges`, `mime` (`canPlayType`), `fmp4`, `yuv`, `scale`, `shared`, `audio`.

## Invariantes de seguridad
- `element` es puro: ni DOM ni procesos ni reloj propio.
- Lo que llega del proceso de medios y de las paginas (MSE) es hostil: cajas MP4 y tamanos validados.
- Los fotogramas se leen de secciones de solo lectura.

## Como probarlo
`cargo test -p rsm-media`; extremo a extremo en `rsmium --test media`. No esta en el humo.

## Archivos clave
`src/element.rs`, `src/fmp4.rs`, `src/shared.rs`, `src/mime.rs`, `src/yuv.rs`.
