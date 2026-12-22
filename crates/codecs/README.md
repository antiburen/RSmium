# rsm-codecs

Decodificadores propios: Opus (con multiflujo), Vorbis I, MP3 (capa III de MPEG-1, 2 y 2.5), FLAC y VP9 perfil 0 de
8 bits; VP8 pendiente. Los usa el proceso de medios y, para `decodeAudioData` (Opus, Vorbis, MP3 y FLAC), el renderer por `rsm-webapi-audio`: alli
corren dentro de la caja de arena del renderer, como el WAV. Estudio y plan en `docs/WEBM.md`.

## Dependencias permitidas
`rsm-sys`, solo por la capa SIMD segura (`rsm_sys::simd`). En pruebas y ejemplos, ademas `rsm-media` (demultiplexor
WebM) y de `rsm-sys` el MD5 por CNG y la CPU del proceso.

## Interfaz publica
`opus` (`OpusDecoder`, `MultiDecoder`, `Head`, `parse_packet_ext`), `mp3` (`Decoder`, `Header`, `SideInfo`),
`flac` (`Decoder`, `StreamInfo`, `FrameHeader`, `parse_metadata`, `crc8`, `crc16`), `vorbis` (`Decoder`, `Ident`,
`Setup`, `is_comment`), `vp9` (`Decoder`, `Frame`, `Plane`).

## Invariantes de seguridad
- `#![forbid(unsafe_code)]`.
- Todo paquete es hostil: sin panicos, tamanos acotados (`vp9::MAX_DIMENSION`, `vp9::MAX_PIXELS`) y ninguna reserva
  dictada por la entrada sin limite.
- FLAC no usa tablas (los CRC se calculan). Vorbis tampoco: la tabla de dB del suelo 1 se calcula con su formula
  (difiere de la impresa en la especificacion como mucho en 1e-6 relativo), y las ventanas y los giros de la
  transformada tambien. La memoria de la configuracion de Vorbis se descuenta de un presupuesto antes de reservarla.
- Tablas: las de VP9 salen del documento de la especificacion (seccion indicada en cada una); las de Opus, de
  RFC 6716 con su aviso BSD; las de MP3, de minimp3 (CC0), y lo demas de MP3 (ventanas, cosenos, cuantizacion
  inversa, intensidad) se calcula (datos de terceros, `docs/NORMAS.md`).

## Como probarlo
`cargo test -p rsm-codecs --release`. Conformidad con los vectores oficiales si se indican sus carpetas:
`RSM_OPUS_VECTORES` (RFC 8251) y `RSM_VP9_VECTORES` (vectores de VP9 con su `.md5`); imprimen lineas `SUITE`
para `pruebas/minimos.txt`. MP3 se compara en sus pruebas con Media Foundation (archivos de su codificador y flujos
sinteticos que recorren toda la sintaxis) y con valores medidos en Chrome donde los dos difieren; FLAC, con un
codificador de prueba (todos los tipos de subtrama) y con Media Foundation (`tests/flac.rs`); Vorbis, con un
generador de flujos al azar (`src/vorbis/synthetic.rs`: suelos 0 y 1, residuos 0, 1 y 2, acoplamientos, submapas y
paquetes cortados) y resumenes de lo que da Chrome con ellos (`src/vorbis/tests.rs`). Rendimiento: `cargo run --release -p rsm-codecs --example medir_codecs -- <webm> audio|video`.

## Archivos clave
`src/opus/mod.rs`, `src/opus/silk.rs`, `src/opus/celt.rs`, `src/vorbis/mod.rs`, `src/mp3/mod.rs`, `src/mp3/layer3.rs`, `src/flac/mod.rs`, `src/vp9/mod.rs`, `src/vp9/decode.rs`, `src/vp9/recon.rs`,
`src/vp9/lf.rs`, `src/vp9/tests.rs`. Nucleos SIMD (prediccion inter, filtro de bucle, transformadas; FFT y filtro de
peine del audio), cada uno probado contra su version escalar: `src/dsp/` (`mc.rs`, `lf16.rs`, `kernels.rs`,
`txfm_x8.rs`, `audio.rs`). Los de audio dan las mismas muestras, bit a bit, con AVX2 y sin el.
