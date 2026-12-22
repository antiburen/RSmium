# rsm-css-values

CSS values without the cascade: numbers and `calc()`, CSS Color 4 colors, the values of each property,
the property table and computed style, shorthands, declarations and their CSSOM, custom
properties and `var()`, environment (`Device`) and `@media`, `@supports` and `@container` conditions.
Split out of `rsm-css` (docs/CRATE-SPLIT.md); embedders keep using the `rsm-css` facade.

## Allowed dependencies
`rsm-css-syntax`.

## Public interface
- `values` (re-exported as `rsm_css::values`) and the types that `rsm-css` re-exports: `Color`,
  `CalcNode`, `DeclarationBlock`, `PropertyId`, `ComputedStyle` and the `properties` table,
  `ShorthandId`, `Device`, `MediaList`...
- Whatever is marked `#[doc(hidden)]` is internal to rsm-css (used by the cascade and the style sheet parser).

## Security invariants
- Hostile values: nesting, `calc()` nodes, grid lines and `var()` bytes are limited
  (`rsm_css_syntax::limits`). A value that exceeds a limit is invalid, never aborts.

## How to test
`cargo test -p rsm-css-values`. The integration tests are in `rsm-css` (`tests/values.rs`,
`tests/cssom.rs`, `tests/cascade.rs`).

## Key files
`src/properties.rs`, `src/shorthand.rs`, `src/declaration.rs`, `src/calc.rs`, `src/color.rs`,
`src/custom.rs`, `src/media.rs`, `src/computed.rs`, `src/values/`.
