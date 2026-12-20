# rsm-css-syntax

Foundation of the CSS crates: CSS Syntax 3 tokenizer, cursor over tokens, serialization utilities
(identifiers, strings, fast hash) and limits against hostile style sheets. Split out of
`rsm-css` (docs/CRATE-SPLIT.md); embedders keep using the `rsm-css` facade.

## Allowed dependencies
None.

## Public interface
- `limits` (re-exported by `rsm-css` as `rsm_css::limits`).
- `token`, `parser`, `util`: internal to rsm-css (`#[doc(hidden)]`), for `rsm-selectors`,
  `rsm-css-values` and the facade.

## Security invariants
- Style sheets are hostile: all limits live in `src/limits.rs`; exceeding them invalidates the
  affected construct, never aborts. The tokenizer does not recurse and matches blocks in a single pass.

## How to test
`cargo test -p rsm-css-syntax`. The integration tests are in `rsm-css` (`tests/syntax.rs`,
`tests/hostile.rs`).

## Key files
`src/token.rs`, `src/parser.rs`, `src/limits.rs`, `src/util.rs`.
