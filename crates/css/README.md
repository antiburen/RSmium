# rsm-css

CSS parser, level 4 selectors, cascade with layers, computed values, invalidation, basic CSSOM and
user agent style sheet. It is the facade of the CSS crates: syntax and limits are in
`rsm-css-syntax`, selectors in `rsm-selectors`, and values, properties and declarations in
`rsm-css-values`; this crate re-exports them and adds style sheets, cascade, stylist and invalidation.

## Allowed dependencies
`rsm-css-syntax`, `rsm-selectors`, `rsm-css-values`, `rsm-dom`.

## Public interface
- `StyleSheet::parse`, `StyleEngine` (`add_sheet`, `restyle`, `style`, DOM change notifications).
- `ComputedStyle` and its groups shared with `Rc`; `values`, `properties`, `selector`, `media`.

## Security invariants
- Style sheets and selectors are hostile: limits in `rsm-css-syntax` (`src/limits.rs`) (rules, nesting, matching
  budget in deep trees).

## How to test
`cargo test -p rsm-css` (`tests/hostile.rs` is the slowest, about 20 s). Covered by the smoke tests through
`rsm-engine --test lifecycle`.

## Key files
`src/engine.rs`, `src/stylist.rs`, `src/cascade.rs`, `src/stylesheet.rs`, `src/hints.rs`, `src/svg.rs`.
