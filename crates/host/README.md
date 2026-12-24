# rsm-host

The browser's broker: it orchestrates the renderers (one per site) and the media and GPU processes, acts as
network broker (cookies, CORS, policies), and manages frames, ports, sockets, fonts, WebGL,
storage and the browser-side IndexedDB (`idb`). Split out of `rsmium` (`src/host/`, `src/idb.rs`,
`src/inbox.rs`; docs/CRATE-SPLIT.md); `rsmium` re-exports it as `rsmium::host`, `rsmium::idb` and
`rsmium::inbox`.

## Allowed dependencies
`rsm-sys`, `rsm-url`, `rsm-net`, `rsm-protocol`, `rsm-media`, `rsm-idb`, `rsm-gfx`, `rsm-text`,
`rsm-webgl`, `rsm-webapi` (only `validate_message` and the IndexedDB extractor and injector), `rsm-strings`,
`rsm-profile`, `rsm-host-base`, the browser's side of the GPU (`rsm-gpuhost`), and the startup
contract of `rsm-mediaproc`. It must not reach, not even indirectly, the renderer or the page engine (`prohibido rsm-host` in
`pruebas/capas.txt`).

## Public interface
`host` (the browser's `Host` and its types), `idb` (`IdbHub`) and `inbox`, for `rsmium`.

## Security invariants
- Everything that comes from a renderer is validated before use (messages, URLs, permissions); a
  disallowed message shuts down the renderer (`GoneReason::Killed`).
- The network is only reached from the broker; renderers ask and the broker decides (origin, cookies, CORS).
- The test hooks (`pruebas`) only exist with that feature, which only `rsmium`'s tests
  enable; the normal binary does not include them.

## How to test
`cargo test -p rsm-host`; the whole broker, through `rsmium`: `cargo test -p rsmium` (`frames`, `processes`,
`idb`, `media`, `gpu`, `webgl`...).

## Key files
`src/host/mod.rs` (processes and pages), `src/frames.rs` (frames, ports, storage access),
`src/network/` (network broker, sockets, scripts), `src/playback/` (media and mixing),
`src/graphics/webgl.rs` (WebGL of the pages), `src/embed.rs`, `src/idb.rs`. The public modules keep their usual paths (`host::gpu`, `host::media`,
`host::broker`...): the GPU one comes from `rsm-gpuhost`, and `inbox` from
`rsm-host-base`.
