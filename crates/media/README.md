# rsm-media

Lo que la reproduccion de medios no necesita del sistema: maquina de estados de `HTMLMediaElement`,
`TimeRanges`, tipos y deteccion de formatos, MP4 fragmentado (MSE), YUV a BGRA, escalado, mezcla de
audio, formato de la memoria compartida y demultiplexores WebM (`webm`), Ogg (`ogg`) y MP3 (`mp3`: tramas y recorte sin huecos) propios.

## Dependencias permitidas
Ninguna. Los codecs de Windows viven en `rsm-sys`; los propios, en `rsm-codecs` (que depende de este crate solo en
pruebas, nunca al reves).

## Interfaz publica
`element`, `ranges`, `mime` (`canPlayType`), `fmp4`, `yuv`, `scale`, `shared`, `audio`, `webm`, `ogg`, `mp3`.

## Invariantes de seguridad
- `element` es puro: ni DOM ni procesos ni reloj propio.
- Lo que llega del proceso de medios y de las paginas (MSE, `decodeAudioData`) es hostil: cajas MP4, elementos EBML
  y paginas Ogg (con su CRC) validados, tamanos acotados.
- Los fotogramas se leen de secciones de solo lectura.

## Como probarlo
`cargo test -p rsm-media`; extremo a extremo en `rsmium --test media`. No esta en el humo.

## Archivos clave
`src/element.rs`, `src/fmp4.rs`, `src/shared.rs`, `src/mime.rs`, `src/yuv.rs`.
