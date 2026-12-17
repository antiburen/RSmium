# rsm-image

Decodificadores PNG/APNG, JPEG, GIF, WebP (VP8 y VP8L), BMP e ICO, animaciones bajo demanda y
codificador PNG. Todo a RGBA8 premultiplicado.

## Dependencias permitidas
`rsm-codec`.

## Interfaz publica
`detect`, `read_info`, `decode`, `decode_scaled` (1/2, 1/4, 1/8), `Animation`, `Image`, `Limits`, `encode_png`.

## Invariantes de seguridad
- Las dimensiones declaradas se comparan con `Limits` antes de reservar nada.
- Una imagen truncada devuelve lo decodificado hasta el corte (`complete == false`), sin panico.

## Como probarlo
`cargo test -p rsm-image` (vectores en `tests/data`, fuzz con `RSM_FUZZ_ITERS`). No esta en el humo:
lo cubre `rsm-engine` al cargar imagenes. Rendimiento: `examples/imgtool.rs`.

## Archivos clave
`src/png.rs`, `src/jpeg.rs`, `src/gif.rs`, `src/webp.rs`, `src/vp8.rs`, `src/vp8l.rs`, `src/anim.rs`.
