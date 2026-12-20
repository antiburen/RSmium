# rsm-pdf

Interprete de PDF (ISO 32000-1/2) para el visor de documentos: lexico, y por fases objetos, xref,
filtros, cifrado estandar, pintura y texto. Plan y estado: `docs/estado/pdf.md`.

## Dependencias permitidas
`rsm-codec` y `rsm-sys` (solo CNG para el cifrado); en F2 `rsm-image`, `rsm-text` y `rsm-gfx`. Nunca red,
DOM, JavaScript, protocolo ni broker (`prohibido rsm-pdf` en `pruebas/capas.txt`).

## Interfaz publica
`Document` (`open`, `open_with_password`, `get`, `resolve`, `stream_data`, `pages`), `Page`, `Object`, `Dict`, `Ref`,
`Stream`, `Limits`, `Budget`, `Error`; por modulos `lexer`, `parser`, `xref`, `filters` y `crypt`.

## Invariantes de seguridad
- Corre en un renderer con sandbox, nunca en el navegador.
- Sin recursion sin cota, sin panicos y sin reservas dictadas por la entrada: todo por `Limits`.
- El trabajo y los bytes decodificados se cobran a un `Budget` antes de hacerlos; al pintar, al de la pagina
  (`Limits::max_page_steps` y `max_page_bytes`), con el coste estimado de rasterizar lo grabado.

## Como probarlo
`cargo test -p rsm-pdf`. Una prueba por limite en `tests/limites.rs` (documento) y `tests/limites_pintura.rs`
(pintura y arreglos de la tercera revision). Fuzz por mutacion con semilla fija en `tests/hostile.rs` (`RSM_FUZZ_ITERS` sube
las iteraciones). Corpus externo de pdf.js con `RSM_PDFJS_DIR` (suite `pdfjs`, `tests/corpus.rs`). Los PDF de
prueba se generan en `tests/common/mod.rs`. No esta en el humo.

## Archivos clave
`src/document.rs`, `src/xref.rs`, `src/parser.rs`, `src/filters.rs`, `src/crypt.rs`, `src/lexer.rs`, `src/limits.rs`,
`tests/common/mod.rs` (escritor de PDF), `tests/common/enc.rs` (cifrado de prueba).
