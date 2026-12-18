# rsm-selectors

Selectores de nivel 4: estructura, analisis, especificidad, serializacion, claves para los cubos del
estilista y coincidencia con elementos del DOM sin recursion sobre el arbol. Salio de `rsm-css`
(docs/DIVISION-DE-CRATES.md); los integradores siguen usando la fachada `rsm-css`.

## Dependencias permitidas
`rsm-css-syntax`, `rsm-dom`.

## Interfaz publica
- `selector` y `matching`, reexportados por `rsm-css` (`Selector`, `SelectorList`,
  `parse_selector_list`, `ElementState`, `MatchContext`, `matches`, `query_selector`...).
- Lo marcado `#[doc(hidden)]` es interno de rsm-css (cubos, `Names`).

## Invariantes de seguridad
- Selectores hostiles: partes, recursion y pasos de coincidencia limitados (`rsm_css_syntax::limits`);
  agotado el presupuesto, el selector no coincide.

## Como probarlo
`cargo test -p rsm-selectors`. Las pruebas de integracion estan en `rsm-css` (`tests/selectors.rs`,
`tests/invalidation.rs`, `tests/hostile.rs`).

## Archivos clave
`src/selector.rs`, `src/matching.rs`.
