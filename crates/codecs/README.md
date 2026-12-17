# rsm-codecs

Decodificadores propios de WebM: Opus (con multiflujo) y VP9 perfil 0 de 8 bits; VP8 y Vorbis pendientes.
Los usara solo el proceso de medios; el renderer no los enlaza. Estudio y plan en `docs/WEBM.md`.

## Dependencias permitidas
Ninguna en tiempo de ejecucion. En pruebas y ejemplos, `rsm-media` (demultiplexor WebM) y `rsm-sys` (MD5 por CNG,
CPU del proceso). La aceleracion SIMD, cuando llegue, solo por `rsm_sys::simd`.

## Interfaz publica
`opus` (`OpusDecoder`, `MultiDecoder`, `Head`, `parse_packet_ext`), `vp9` (`Decoder`, `Frame`, `Plane`).

## Invariantes de seguridad
- `#![forbid(unsafe_code)]`.
- Todo paquete es hostil: sin panicos, tamanos acotados (`vp9::MAX_DIMENSION`, `vp9::MAX_PIXELS`) y ninguna reserva
  dictada por la entrada sin limite.
- Tablas: las de VP9 salen del documento de la especificacion (seccion indicada en cada una); las de Opus, de
  RFC 6716 con su aviso BSD (datos de terceros, `docs/NORMAS.md`).

## Como probarlo
`cargo test -p rsm-codecs --release`. Conformidad con los vectores oficiales si se indican sus carpetas:
`RSM_OPUS_VECTORES` (RFC 8251) y `RSM_VP9_VECTORES` (vectores de VP9 con su `.md5`); imprimen lineas `SUITE`
para `pruebas/minimos.txt`. Rendimiento: `cargo run --release -p rsm-codecs --example medir_codecs -- <webm> audio|video`.

## Archivos clave
`src/opus/mod.rs`, `src/opus/silk.rs`, `src/opus/celt.rs`, `src/vp9/mod.rs`, `src/vp9/decode.rs`, `src/vp9/recon.rs`,
`src/vp9/lf.rs`, `src/vp9/tests.rs`.
