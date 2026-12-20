# rsm-image

Decodificadores PNG/APNG, JPEG, GIF, WebP (VP8 y VP8L), BMP e ICO, animaciones bajo demanda y
codificador PNG. Todo a RGBA8 premultiplicado. AVIF: el contenedor HEIF (`avif.rs`), la conversion de YUV a RGB
(`yuv.rs`) y AV1 con `rsm-av1` (8 a 12 bits, cualquier submuestreo).

## Dependencias permitidas
`rsm-codec`, `rsm-av1`.

## Interfaz publica
`detect`, `read_info`, `decode`, `decode_scaled` (1/2, 1/4, 1/8), `Animation`, `Image`, `Limits`, `encode_png`.

## Invariantes de seguridad
- Las dimensiones declaradas se comparan con `Limits` antes de reservar nada.
- Una imagen truncada devuelve lo decodificado hasta el corte (`complete == false`), sin panico.
- JPEG: como mucho 99 scans (cada uno recorre la imagen entera); con 100 o mas la decodificacion falla, como en
  Chrome.
- AVIF: topes de cajas, elementos, trozos, propiedades, referencias, teselas, OBU de `av1C` e ICC (`avif::MAX_*`); los
  datos de los elementos no suman mas que el archivo; cada imagen se comprueba con `Limits` (tambien en planos de
  16 bits) antes de decodificarla, y los planos que entrega el decodificador se validan antes de leerlos.

## Como probarlo
`cargo test -p rsm-image` (vectores en `tests/data`, fuzz con `RSM_FUZZ_ITERS`; imagenes AVIF externas con su PNG
en `RSM_AVIF_IMAGENES`). No esta en el humo:
lo cubre `rsm-engine` al cargar imagenes. Rendimiento: `examples/imgtool.rs`.

## Archivos clave
`src/png.rs`, `src/jpeg.rs`, `src/gif.rs`, `src/webp.rs`, `src/vp8.rs`, `src/vp8l.rs`, `src/anim.rs`.
