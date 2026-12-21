# rsm-codec

Compresion y sumas: inflate, zlib, gzip, brotli y zstd (de una vez y en streaming), compresor deflate,
CRC32, Adler32 y base64.

## Dependencias permitidas
Ninguna.

## Interfaz publica
- `decompress(formato, entrada, max_salida)` y `Decoder` (streaming, el que usa la red).
- `inflate`, `zlib_decompress`, `gzip_decompress`, `brotli_decompress`, `zstd_decompress`.
- `is_zstd_window_error`: distingue la ventana zstd mayor de 8 MiB (Chrome da
  `ERR_ZSTD_WINDOW_SIZE_TOO_BIG`).
- `deflate` (compresor), `base64`, `crc32`, `adler32`.

## Invariantes de seguridad
- La salida nunca supera `max_output`; no hay recursion.
- Ninguna reserva depende de tamanos declarados en la entrada (salvo la ventana de brotli, acotada
  a 16 MiB por el formato, y la de zstd, a 8 MiB como Chrome).
- zstd: sin diccionarios; un bloque comprimido entero (<= 128 KiB) es la unidad que se espera.

## Como probarlo
`cargo test -p rsm-codec`. Pruebas con vectores en `tests/data` y fuzz propio
(`RSM_FUZZ_ITERS` sube las iteraciones). No esta en el humo. `RSM_ZSTD_VECTORES` apunta a tramas
zstd externas (los `golden-decompression*` del repositorio de zstd o un corpus de libzstd con su
`.raw`); `tests/gen_fixtures.py` rehace `tests/data` (paquetes de Python `brotli` y `zstandard`).

## Archivos clave
`src/inflate.rs`, `src/brotli.rs`, `src/zstd.rs`, `src/container.rs` (streaming), `src/deflate.rs`.
