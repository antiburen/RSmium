# rsm-mediaproc

The browser's media process: it runs the system decoders (Media Foundation) on hostile data
in an isolated process; it receives the bytes over IPC and returns metadata, NV12 video frames and audio in
shared memory. Split out of `rsmium` (`src/media/`, docs/CRATE-SPLIT.md); `rsmium` re-exports it
as `rsmium::media` and starts it from `main_entry`.

## Allowed dependencies
`rsm-sys`, `rsm-media`, `rsm-protocol`. It must not reach, even indirectly, the network, the broker, the profile,
the renderer, the engine, the web API or JavaScript (`prohibido rsm-mediaproc` in `pruebas/capas.txt`).

## Public interface
`media` (used by `rsmium`): `child_entry`, the startup contract (`ARG_*`, `ENV_*`, `channel_limits`) and `Shm`.

## Security invariants
- It runs with the renderer sandbox plus the bare minimum Media Foundation needs (`rsm_sys::sandbox::media_config`);
  it knows no URLs, cookies or page. If a malicious file brings it down, the page just gets an error.
- Bytes go through a bounded cache; messages from the browser are validated.

## How to test
Through `rsmium`: `cargo test -p rsmium --test media` (and `hevc`, `processes`); the `wpt-engine` suite
(`media-elements`, `media-source`).

## Key files
`src/media/mod.rs`, `src/media/player.rs`, `src/media/mse.rs`, `src/media/remote.rs`, `src/media/cache.rs`.
