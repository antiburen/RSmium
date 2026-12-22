# rsm-layout

Incremental layout: block, inline, floats, positioning, flexbox, grid, tables and multi-column,
with geometry queries, paint order and hit testing.

## Allowed dependencies
`rsm-dom`, `rsm-css`, `rsm-text`.

## Public interface
`Layout` (`new`, notifications such as `node_changed`, `update`, `set_scroll`), `Frag`, `Line`, `PaintItem`,
`Hit`, `ScrollMetrics`, `TextPosition`, `limits`.

## Security invariants
- Trees and styles come from the page: iterative traversals, sizes bounded by `MAX_LEN` and the limits
  in `src/limits.rs`.
- Scrolling does not re-lay anything out; it is applied in queries and painting.

## How to test
`cargo test -p rsm-layout` (`tests/chrome.rs` compares against Chrome results in `tests/cases`).
Covered by the smoke level through `rsm-engine --test lifecycle`.

## Key files
`src/tree.rs`, `src/engine.rs`, `src/block.rs`, `src/inline.rs`, `src/lines.rs`, `src/flex.rs`,
`src/grid.rs`, `src/table.rs`, `src/paint.rs`, `src/query.rs`.
