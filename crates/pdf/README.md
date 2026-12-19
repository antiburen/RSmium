# rsm-pdf

Interprete de PDF (ISO 32000-1/2) para el visor de documentos: lexico, y por fases objetos, xref,
filtros, cifrado estandar, pintura y texto. Plan y estado: `docs/estado/pdf.md`.

## Dependencias permitidas
`rsm-codec`; mas adelante `rsm-image`, `rsm-text`, `rsm-gfx` y `rsm-sys` (CNG para el cifrado). Nunca red,
DOM, JavaScript, protocolo ni broker (`prohibido rsm-pdf` en `pruebas/capas.txt`).

## Interfaz publica
`Limits`, `Budget`, `Error`, `lexer::{Lexer, Token, parse_number}`.

## Invariantes de seguridad
- Corre en un renderer con sandbox, nunca en el navegador.
- Sin recursion sin cota, sin panicos y sin reservas dictadas por la entrada: todo por `Limits`.
- El trabajo y los bytes decodificados se cobran a un `Budget` antes de hacerlos.

## Como probarlo
`cargo test -p rsm-pdf`. Fuzz por mutacion con semilla fija en `tests/hostile.rs` (`RSM_FUZZ_ITERS` sube
las iteraciones). Corpus externo de pdf.js con `RSM_PDFJS_DIR` (suite `pdfjs`, `tests/corpus.rs`). Los PDF de
prueba se generan en `tests/common/mod.rs`. No esta en el humo.

## Archivos clave
`src/lexer.rs`, `src/limits.rs`, `tests/common/mod.rs`.
