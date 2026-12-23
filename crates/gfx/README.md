# rsm-gfx

Display list with a validated binary format and a 2D software rasterizer, tiled, parallel and driven by
damaged regions.

## Allowed dependencies
`rsm-text`.

## Public interface
`list` (`DisplayList`, `Builder`), `codec` (encoding and decoding lists), `render` (`Renderer`,
`RenderOptions`, `scroll`), `filter` (SVG filter graphs), `geom`, `path`, `paint`, `blend`.

## Security invariants
- A display list coming from a renderer is hostile: `codec` validates everything when decoding.
- Layers and temporary buffers are bounded to the visible area.
- Filter graphs are bounded: 32 steps, 512 px of reach, 4 M pixels per surface and 16 M among the live ones.

## How to test
`cargo test -p rsm-gfx` (`tests/pixels.rs` compares pixels). Covered by the smoke tests through
`rsm-engine --test lifecycle`.

## Key files
`src/render.rs`, `src/list.rs`, `src/codec.rs`, `src/filter.rs`, `src/path.rs`, `src/paint.rs`, `src/blend.rs`.
