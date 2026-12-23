# rsm-compose

Recording of a page's display list (with the marks that give the damaged area) and composition of its
frames, so that the document can be scrolled without the page. Split out of `rsm-engine`
(`compose.rs` and `display.rs`); the engine re-exports it as `rsm_engine::compose`.

## Allowed dependencies
`rsm-gfx`, `rsm-layout`, `rsm-text`. No DOM, styles or scripts.

## Public interface
`Composer`, `Frame`, `ScrollOrder`, `PlacedFrame`, `VideoLayer`, `GlPlace` (used by the host of a page),
`display` (the `Recorder` the engine paints with) and `MAX_FRAMES` (re-exported by `rsm_engine::limits`).

## Security invariants
- At most `MAX_FRAMES` (256) frame slots per document; a list from a hostile page cannot grow them.

## How to test
`cargo test -p rsm-compose`; composition against a full paint in `rsm-engine` (`tests/compose.rs`).

## Key files
`src/compose.rs`, `src/display.rs`.
