# rsm-svg

SVG to drawing commands: shapes, paths, groups, `use`, gradients, patterns, markers, masks, clips, filters,
`<image>` and text, for `<svg>` in a document and for SVG files loaded as images; the geometry that the SVG DOM asks
for and hit testing inside an `<svg>`. Split out of `rsm-engine` (`src/svg/`, docs/CRATE-SPLIT.md), moving code only.

## Allowed dependencies
`rsm-url`, `rsm-dom`, `rsm-html`, `rsm-css`, `rsm-image`, `rsm-text`, `rsm-gfx`, `rsm-layout`. It must not
reach, not even indirectly, JavaScript, the web API or the network (`prohibido rsm-svg` in `pruebas/capas.txt`).

## Public interface
`render`, `load` (a standalone file), `html_filter` and `stages` (the layers of a `filter` list, also for HTML
boxes), `natural_size`, `hit_test`, the geometry functions (`geometry`,
`text_chars`, `ctm`, `viewport_of`), `Resources` (what an inline `<svg>` takes from its page: base URL,
images and the files cited by `<use>`; the engine implements it on its view), `sprites`, `limits`
(re-exported by `rsm_engine::limits`) and `pixels` (decoding and rasterizing to bitmaps, which the engine's
page images also use).

## Security invariants
- Everything is hostile: `MAX_SVG_BYTES` (4 MiB) per file, `MAX_SVG_ITEMS` (50,000) drawing commands, bounded
  nesting of elements, `use` and files inside files.
- No requests of its own: whatever it needs from outside is asked through `Resources`, and the page decides.

## How to test
`cargo test -p rsm-svg`; end to end through `rsm-engine` (`--test svg_paint`, `svg_dom`, `svg_document`) and the
WPT `svg` folder.

## Key files
`src/lib.rs` (rendering), `src/filter.rs`, `src/geometry.rs`, `src/hit.rs`, `src/text.rs`, `src/server.rs` (gradients and
patterns), `src/resources.rs`.
