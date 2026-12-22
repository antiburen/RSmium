# rsm-anim

The engine's CSS transitions and animations, plus the `Element.animate()` ones that `rsm-webapi` hands it
(`ScriptAnimation`): per-element state, value interpolation and what has to be applied at each
instant. Split out of `rsm-engine` (`src/anim.rs`, docs/CRATE-SPLIT.md); the engine uses it as
`crate::anim` and re-exports its limit in `rsm_engine::limits`.

## Allowed dependencies
`rsm-css`, `rsm-dom`, `rsm-webapi-host` (in tests, `rsm-html`). It must not reach, not even indirectly,
JavaScript, the web API or the network (`prohibido rsm-anim` in `pruebas/capas.txt`).

## Public interface
`limits` (`MAX_ANIMATIONS`, re-exported by `rsm_engine::limits`). `anim` is internal to the engine.

## Security invariants
- Hostile style sheets and scripts: at most `MAX_ANIMATIONS` (2,000) running animations and transitions.

## How to test
`cargo test -p rsm-anim`; through `rsm-engine` and the `wpt-engine` suite (`web-animations`).

## Key files
`src/anim.rs`, `src/limits.rs`.
