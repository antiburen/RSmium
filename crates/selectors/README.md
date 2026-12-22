# rsm-selectors

Level 4 selectors: structure, parsing, specificity, serialization, keys for the style resolver's
buckets and matching against DOM elements without recursion over the tree. Split out of `rsm-css`
(docs/CRATE-SPLIT.md); embedders keep using the `rsm-css` facade.

## Allowed dependencies
`rsm-css-syntax`, `rsm-dom`.

## Public interface
- `selector` and `matching`, re-exported by `rsm-css` (`Selector`, `SelectorList`,
  `parse_selector_list`, `ElementState`, `MatchContext`, `matches`, `query_selector`...).
- Whatever is marked `#[doc(hidden)]` is internal to rsm-css (buckets, `Names`).

## Security invariants
- Hostile selectors: parts, recursion and matching steps are limited (`rsm_css_syntax::limits`);
  once the budget is exhausted, the selector does not match.

## How to test
`cargo test -p rsm-selectors`. The integration tests are in `rsm-css` (`tests/selectors.rs`,
`tests/invalidation.rs`, `tests/hostile.rs`).

## Key files
`src/selector.rs`, `src/matching.rs`.
