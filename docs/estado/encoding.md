# encoding

**Resumen:** Encoding Standard completo en `rsm-encoding`: las 40 codificaciones con sus etiquetas,
decodificadores y codificadores, modos `replacement`, `fatal` y `html`, decodificacion por trozos y BOM.

- Comprobado contra los indices del estandar puntero a puntero y punto de codigo a punto de codigo
  (`tests/indices.rs` con `RSM_ENCODING_INDICES_DIR`), y por troceado en cada posicion.
- Datos: `data/indices.bin` 134 KB en el ejecutable (frente a 169 KB de tablas densas), sin memoria propia
  para decodificar. Las tablas inversas para codificar se crean al usarse: de 12 a 37 KB por indice,
  128 KB si se usan todos.
- Deteccion de la codificacion de documentos sin BOM, cabecera ni `<meta>`: detector propio para Shift_JIS,
  EUC-JP, GBK, Big5, EUC-KR, windows-1251 y KOI8-R; UTF-8 solo en `file:` (como Chrome). En documentos de red,
  una codificacion CJK solo se detecta si es la de su dominio de nivel superior (`.jp`, `.cn`, `.tw`, `.hk`, `.kr`)
  y con al menos 128 caracteres no ASCII validos: las paginas CJK sin `charset` fuera de su dominio (por ejemplo
  una japonesa en `.com`) se ven con la codificacion por defecto (windows-1252). En `file:` tambien sin pista,
  con 512 caracteres. El cirilico pide 512 caracteres, o 128 en `.ru`, `.by`, `.ua`... ISO-2022-JP no se detecta
  nunca (como en Chrome): solo vale declarada. Asi unos pocos cientos de bytes reflejados por un atacante no
  pueden cambiar la codificacion de una pagina.
- Uso: el analizador HTML (BOM, cabecera, `<meta>` y deteccion con la pista del dominio de nivel superior;
  por defecto windows-1252), `document.characterSet`, `TextDecoder` (modos `fatal` e `ignoreBOM`, por trozos),
  `FileReader.readAsText` y XHR (`charset` de la respuesta o de `overrideMimeType`; la BOM manda), la consulta
  de las URL del documento (enlaces, `a.href`, XHR, `location`...; `fetch` siempre en UTF-8), los formularios
  (`accept-charset`, `_charset_`, los tres `enctype`, con y sin scripts), los scripts clasicos y las hojas de
  estilo sin `charset` (la codificacion del documento). `TextEncoder` y `fetch().text()` siguen en UTF-8, como
  manda el estandar.
- Seguridad: la deteccion solo puede elegir las codificaciones de arriba; nunca UTF-16 sin BOM, ISO-2022-JP ni
  nada fuera del estandar, y un texto UTF-8 valido nunca se lee como otra. Un `<meta charset>` tardio solo rehace
  el documento si la ventana aun no ha ejecutado JS (ni scripts ni manejadores), y al rehacerlo desconecta los
  marcos del documento viejo. Lo que no cabe en la codificacion de una consulta sale como `%26%23NNNN%3B`.
- Mas estricto que el estandar (por seguridad): en la consulta de una URL de un documento ISO-2022-JP, todos
  los bytes que emite el codificador para algo que no es un caracter ASCII del texto (escapes y pares JIS, que
  usan 0x21..=0x7E e incluyen `&`, `=` o `#`) salen como `%XX`; los caracteres ASCII del autor (tambien en el
  estado Roman, tras `¥` o `‾`) quedan tal cual; el estandar solo escapa los de su conjunto y la URL podria ganar
  parametros. En los formularios no hace falta: su conjunto ya los escapa todos. Por eso fallan 9 de las 12
  subpruebas de WPT `encoding/iso-2022-jp-encoder.html`, que esperan los bytes JIS sin escapar.
- El analisis especulativo (precarga) lee los atributos y resuelve las URL en la codificacion del documento,
  como el parser.
- Probado con paginas reales frente a Chrome: aozora.gr.jp (Shift_JIS por `<meta>`), zol.com.cn (GBK por
  cabecera) y jjwxc.net (gb18030, con scripts grandes en GBK por su atributo `charset`).

No soportado:
- La deteccion no reconoce otras codificaciones de un byte (griego, hebreo, arabe, centroeuropeas...): esas
  paginas sin declarar usan la codificacion por defecto.
