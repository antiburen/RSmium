# rsm-html

Parser y serializador HTML (WHATWG): tokenizador, construccion del arbol y fragmentos. Las
codificaciones son de `rsm-encoding` (reexportado como `rsm_html::encoding`).

## Dependencias permitidas
`rsm-dom`, `rsm-encoding`.

## Interfaz publica
- `Parser` incremental (bytes o texto por trozos; se detiene en cada `<script>` para `document.write`).
- `parse_document`, `parse_bytes`, `parse_fragment`.
- `serialize`, `serialize_outer`, `Encoding`, `encoding` (reexportados de `rsm-encoding`).
- `ParserOptions::detection`: deteccion por el contenido sin BOM, cabecera ni `<meta>`.

## Invariantes de seguridad
- El resultado no depende de como lleguen troceados los datos.
- Profundidad y elementos de formato activos acotados (`MAX_DEPTH`, `MAX_ACTIVE_FORMATTING`).

## Como probarlo
`cargo test -p rsm-html`. Con `RSM_HTML5LIB_DIR` se pasa html5lib-tests (`tests/html5lib.rs`, la
suite `html5lib` de `cargo x suites`). Humo: `-p rsm-html --test api`.

## Archivos clave
`src/tokenizer.rs`, `src/tree_builder.rs`, `src/parser.rs`, `src/serialize.rs`.
Generado: `src/entities_data.rs`.
