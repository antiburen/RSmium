# encoding

**Resumen:** Encoding Standard completo en `rsm-encoding`: las 40 codificaciones con sus etiquetas,
decodificadores y codificadores, modos `replacement`, `fatal` y `html`, decodificacion por trozos y BOM.

- Comprobado contra los indices del estandar puntero a puntero y punto de codigo a punto de codigo
  (`tests/indices.rs` con `RSM_ENCODING_INDICES_DIR`), y por troceado en cada posicion.
- Datos: `data/indices.bin` 134 KB en el ejecutable (frente a 169 KB de tablas densas), sin memoria propia
  para decodificar. Las tablas inversas para codificar se crean al usarse: de 12 a 37 KB por indice,
  128 KB si se usan todos.
- Deteccion de la codificacion de documentos sin BOM, cabecera ni `<meta>`: detector propio para Shift_JIS,
  EUC-JP, ISO-2022-JP, GBK, Big5, EUC-KR, windows-1251 y KOI8-R; UTF-8 solo en `file:` (como Chrome).

No soportado:
- La deteccion no reconoce otras codificaciones de un byte (griego, hebreo, arabe, centroeuropeas...): esas
  paginas sin declarar usan la codificacion por defecto.
