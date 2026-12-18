# rsm-css-syntax

Base de los crates de CSS: tokenizador de CSS Syntax 3, cursor sobre tokens, utilidades de
serializacion (identificadores, cadenas, hash rapido) y limites frente a hojas hostiles. Salio de
`rsm-css` (docs/DIVISION-DE-CRATES.md); los integradores siguen usando la fachada `rsm-css`.

## Dependencias permitidas
Ninguna.

## Interfaz publica
- `limits` (reexportado por `rsm-css` como `rsm_css::limits`).
- `token`, `parser`, `util`: internos de rsm-css (`#[doc(hidden)]`), para `rsm-selectors`,
  `rsm-css-values` y la fachada.

## Invariantes de seguridad
- Las hojas son hostiles: todos los limites viven en `src/limits.rs`; superarlos invalida la
  construccion afectada, nunca aborta. El tokenizador no recurre y empareja bloques en una pasada.

## Como probarlo
`cargo test -p rsm-css-syntax`. Las pruebas de integracion estan en `rsm-css` (`tests/syntax.rs`,
`tests/hostile.rs`).

## Archivos clave
`src/token.rs`, `src/parser.rs`, `src/limits.rs`, `src/util.rs`.
