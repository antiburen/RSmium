# rsm-codec

Compresion y sumas: inflate, zlib, gzip y brotli (de una vez y en streaming), compresor deflate,
CRC32, Adler32 y base64.

## Dependencias permitidas
Ninguna.

## Interfaz publica
- `decompress(formato, entrada, max_salida)` y `Decoder` (streaming, el que usa la red).
- `inflate`, `zlib_decompress`, `gzip_decompress`, `brotli_decompress`.
- `deflate` (compresor), `base64`, `crc32`, `adler32`.

## Invariantes de seguridad
- La salida nunca supera `max_output`; no hay recursion.
- Ninguna reserva depende de tamanos declarados en la entrada (salvo la ventana de brotli, acotada
  a 16 MiB por el formato).

## Como probarlo
`cargo test -p rsm-codec`. Pruebas con vectores en `tests/data` y fuzz propio
(`RSM_FUZZ_ITERS` sube las iteraciones). No esta en el humo.

## Archivos clave
`src/inflate.rs`, `src/brotli.rs`, `src/container.rs` (streaming), `src/deflate.rs`.
