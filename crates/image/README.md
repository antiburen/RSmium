# rsm-image

Decodificadores PNG/APNG, JPEG, GIF, WebP (VP8 y VP8L), BMP e ICO, animaciones bajo demanda y
codificador PNG. Todo a RGBA8 premultiplicado. De AVIF, el contenedor HEIF (`avif.rs`) y la conversion de YUV a
RGB (`yuv.rs`); el decodificador de AV1 llega en la fase 2.

## Dependencias permitidas
`rsm-codec`.

## Interfaz publica
`detect`, `read_info`, `decode`, `decode_scaled` (1/2, 1/4, 1/8), `Animation`, `Image`, `Limits`, `encode_png`.

## Invariantes de seguridad
- Las dimensiones declaradas se comparan con `Limits` antes de reservar nada.
- Una imagen truncada devuelve lo decodificado hasta el corte (`complete == false`), sin panico.
- AVIF: topes de cajas, anidamiento, elementos, trozos, propiedades, referencias, teselas e ICC (`avif::MAX_*`); los
  datos de los elementos no suman mas que el archivo; cada imagen se comprueba con `Limits` (tambien en planos de
  16 bits) antes de decodificarla, y los planos que entrega el decodificador se validan antes de leerlos.

## Como probarlo
`cargo test -p rsm-image` (vectores en `tests/data`, fuzz con `RSM_FUZZ_ITERS`). No esta en el humo:
lo cubre `rsm-engine` al cargar imagenes. Rendimiento: `examples/imgtool.rs`.

## Archivos clave
`src/png.rs`, `src/jpeg.rs`, `src/gif.rs`, `src/webp.rs`, `src/vp8.rs`, `src/vp8l.rs`, `src/anim.rs`.
