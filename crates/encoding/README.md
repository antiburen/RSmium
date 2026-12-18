# rsm-encoding

Encoding Standard (WHATWG): etiquetas, decodificadores y codificadores de todas sus codificaciones
(UTF-8, UTF-16, las de un byte, gbk, gb18030, Big5, EUC-JP, ISO-2022-JP, Shift_JIS, EUC-KR,
`replacement` y `x-user-defined`) y lo que decide la codificacion de un documento HTML: BOM,
prescan de `<meta>` y deteccion por el contenido.

## Dependencias permitidas
Ninguna. `#![forbid(unsafe_code)]`.

## Interfaz publica
- `Encoding`: `for_label` ("get an encoding", recorta solo espacios ASCII), `name`, `output_encoding`.
- `Decoder`: por trozos; modo `replacement` o `fatal`; `Bom::{Keep, Strip, Sniff}`. `decode_bytes`
  ("decode", la BOM manda) y `decode_without_bom`.
- `Encoder`: modo `fatal` (`encode`), `html` (`encode_html`, `&#NNNN;`) y por partes
  (`encode_parts`, "encode or fail" de las URL). `encode` y `encode_or_fail` de una vez.
- `sniff_bom`, `prescan` (HTML) y `detect` con `Detection` (heuristica propia, como la de Chrome:
  UTF-8 solo si se permite).
- `encoder_table_bytes`: memoria de las tablas inversas ya construidas.

## Invariantes de seguridad
- Toda entrada es hostil: sin panicos, tiempo lineal y memoria acotada por la entrada.
- El resultado de decodificar no depende de como se trocee la entrada.

## Datos
`data/indices.bin` (134 KB, en el ejecutable y compartido entre procesos) y `src/tables.rs` salen
de los archivos del estandar con `cargo x codificaciones <carpeta>`; `--comprobar` verifica que
coinciden. Licencia y procedencia: `data/AVISO.txt`. Para codificar, cada indice construye la
primera vez que se usa una tabla inversa de sus literales (2 bytes por literal, de 12 a 37 KB por indice: 128 KB si se
usan todos, medido en `index::tests::reverse_tables_memory`).

## Como probarlo
`cargo test -p rsm-encoding`. Con `RSM_ENCODING_INDICES_DIR` (la carpeta de los `index-*.txt`)
`tests/indices.rs` compara cada puntero y cada punto de codigo con los indices del estandar.
Las WPT de `encoding` van por el arnes del motor (`wpt-engine encoding`).

## Archivos clave
`src/decode.rs`, `src/encode.rs`, `src/index.rs`, `src/detect.rs`, `src/prescan.rs`.
Generados: `src/tables.rs`, `data/indices.bin`.
