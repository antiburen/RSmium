# rsm-css-values

Valores de CSS sin la cascada: numeros y `calc()`, colores de CSS Color 4, valores de cada propiedad,
tabla de propiedades y estilo computado, abreviaturas, declaraciones y su CSSOM, propiedades
personalizadas y `var()`, entorno (`Device`) y condiciones de `@media`, `@supports` y `@container`.
Salio de `rsm-css` (docs/DIVISION-DE-CRATES.md); los integradores siguen usando la fachada `rsm-css`.

## Dependencias permitidas
`rsm-css-syntax`.

## Interfaz publica
- `values` (reexportado como `rsm_css::values`) y los tipos que reexporta `rsm-css`: `Color`,
  `CalcNode`, `DeclarationBlock`, `PropertyId`, `ComputedStyle` y la tabla de `properties`,
  `ShorthandId`, `Device`, `MediaList`...
- Lo marcado `#[doc(hidden)]` es interno de rsm-css (lo usan la cascada y el analizador de hojas).

## Invariantes de seguridad
- Valores hostiles: anidamiento, nodos de `calc()`, lineas de rejilla y bytes de `var()` limitados
  (`rsm_css_syntax::limits`). Un valor que supera un limite es invalido, nunca aborta.

## Como probarlo
`cargo test -p rsm-css-values`. Las pruebas de integracion estan en `rsm-css` (`tests/values.rs`,
`tests/cssom.rs`, `tests/cascade.rs`).

## Archivos clave
`src/properties.rs`, `src/shorthand.rs`, `src/declaration.rs`, `src/calc.rs`, `src/color.rs`,
`src/custom.rs`, `src/media.rs`, `src/computed.rs`, `src/values/`.
