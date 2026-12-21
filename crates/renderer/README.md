# rsm-renderer

The browser's renderer process, sandboxed: one process per site with the engines of its pages
(`rsm-engine`), the compositor that rasterizes and presents to the shared surface, the fonts and the
provisional text engine. Also the identity it reads from the environment at startup (`identity`) and the
`Shm` wrapper for shared memory (`media`). Split out of `rsmium` (`src/renderer/`, docs/CRATE-SPLIT.md);
`rsmium` re-exports it as `rsmium::renderer` and starts it from `main_entry`.

## Allowed dependencies
`rsm-sys`, `rsm-url`, `rsm-image`, `rsm-text`, `rsm-gfx`, `rsm-protocol`, `rsm-engine`, `rsm-media`,
`rsm-webapi`, `rsm-webgl`, `rsm-pdf`, `rsm-strings`. It must not reach, even indirectly, the network, the
broker, the profile or the media and GPU processes (`prohibido rsm-renderer` in `pruebas/capas.txt`).

## Public interface
`renderer` (`child_main`, `engine::PageEngine`, `webgl::ENV_NO_WEBGL2`...), `identity` (`ClientHints`,
`ENV_*`, `apply_in_renderer`) and `media::Shm`, all for `rsmium`.

## Security invariants
- It verifies its isolation before anything else (`child_main`); it only talks to the browser over IPC.
- The identity is only read from the environment set by the browser; nothing on the page changes it.
- `media::Shm` is a copy of the one in `rsm-mediaproc` (to avoid depending on that crate); the
  `shm_del_renderer_igual_que_el_de_medios` test in `rsmium` checks that both behave the same.
- The test hooks (`pruebas`) only exist with that feature, which only the `rsmium` tests
  enable; the normal binary does not include them.

## How to test
`cargo test -p rsm-renderer` (unit tests for `compositor`, `page`, `provisional`, `pdf_view`...). The whole process, through
`rsmium`: `cargo test -p rsmium` (`processes`, `frames`, `webgl`, `identity`...).

## Key files
`src/renderer/mod.rs`, `src/renderer/page.rs`, `src/renderer/compositor.rs`, `src/renderer/engine.rs`,
`src/renderer/webgl.rs`, `src/renderer/pdf_view.rs` (visor de PDF: sustituye al motor de paginas cuando
la respuesta es un PDF; pinta con `rsm-pdf`, sin JavaScript), `src/identity.rs`, `src/media.rs`.
