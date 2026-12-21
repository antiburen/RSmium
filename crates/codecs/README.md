# rsm-codecs

Decodificadores propios: Opus (con multiflujo), MP3 (capa III de MPEG-1, 2 y 2.5), FLAC y VP9 perfil 0 de 8 bits;
VP8 y Vorbis pendientes. Los usa el proceso de medios y, para `decodeAudioData` (Opus, MP3 y FLAC), el renderer por `rsm-webapi-audio`: alli
corren dentro de la caja de arena del renderer, como el WAV. Estudio y plan en `docs/WEBM.md`.

## Dependencias permitidas
`rsm-sys`, solo por la capa SIMD segura (`rsm_sys::simd`). En pruebas y ejemplos, ademas `rsm-media` (demultiplexor
WebM) y de `rsm-sys` el MD5 por CNG y la CPU del proceso.

## Interfaz publica
`opus` (`OpusDecoder`, `MultiDecoder`, `Head`, `parse_packet_ext`), `mp3` (`Decoder`, `Header`, `SideInfo`),
`flac` (`Decoder`, `StreamInfo`, `FrameHeader`, `parse_metadata`, `crc8`, `crc16`), `vp9` (`Decoder`, `Frame`, `Plane`).

## Invariantes de seguridad
- `#![forbid(unsafe_code)]`.
- Todo paquete es hostil: sin panicos, tamanos acotados (`vp9::MAX_DIMENSION`, `vp9::MAX_PIXELS`) y ninguna reserva
  dictada por la entrada sin limite.
- FLAC no usa tablas (los CRC se calculan).
- Tablas: las de VP9 salen del documento de la especificacion (seccion indicada en cada una); las de Opus, de
  RFC 6716 con su aviso BSD; las de MP3, de minimp3 (CC0), y lo demas de MP3 (ventanas, cosenos, cuantizacion
  inversa, intensidad) se calcula (datos de terceros, `docs/NORMAS.md`).

## Como probarlo
`cargo test -p rsm-codecs --release`. Conformidad con los vectores oficiales si se indican sus carpetas:
`RSM_OPUS_VECTORES` (RFC 8251) y `RSM_VP9_VECTORES` (vectores de VP9 con su `.md5`); imprimen lineas `SUITE`
para `pruebas/minimos.txt`. MP3 se compara en sus pruebas con Media Foundation (archivos de su codificador y flujos
sinteticos que recorren toda la sintaxis) y con valores medidos en Chrome donde los dos difieren; FLAC, con un
codificador de prueba (todos los tipos de subtrama) y con Media Foundation (`tests/flac.rs`). Rendimiento: `cargo run --release -p rsm-codecs --example medir_codecs -- <webm> audio|video`.

## Archivos clave
`src/opus/mod.rs`, `src/opus/silk.rs`, `src/opus/celt.rs`, `src/mp3/mod.rs`, `src/mp3/layer3.rs`, `src/flac/mod.rs`, `src/vp9/mod.rs`, `src/vp9/decode.rs`, `src/vp9/recon.rs`,
`src/vp9/lf.rs`, `src/vp9/tests.rs`. Nucleos SIMD (prediccion inter, filtro de bucle, transformadas), cada uno probado
contra su version escalar: `src/dsp/` (`mc.rs`, `lf16.rs`, `kernels.rs`, `txfm_x8.rs`).
