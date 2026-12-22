# rsmium (crates/browser)

The application: window and UI, tabs, omnibox, profile, downloads, passwords, network broker
and process orchestration (sandboxed per-site renderers and media processes).

## Allowed dependencies
Any workspace crate it needs (`rsm-sys`, `rsm-net`, `rsm-protocol`, `rsm-engine`...). It is the
only one that talks to both the system and the network. The renderer code (`src/renderer/`) only
uses the engine and the protocol.

## Public interface
Binary `rsmium`. Modules: `app` (window and UI), `host` (renderers, frames, ports, sockets,
IndexedDB, media), `renderer` (renderer process), `media` (media process), `profile`, `storage`,
`passwords`, `downloads`.

## Security invariants
- Every message from the renderer is hostile: its shape and ownership (page, document, request) are
  validated; speaking on behalf of another page gets the renderer killed.
- The browser sets the origin, top-level site and isolation; it applies the embedding policy
  (`host/embed.rs`) and the cookie and local-network policies.
- Processes are launched only through `rsm_sys::sandbox::launch`.

## How to test
`cargo test -p rsmium` (real processes: `tests/processes.rs`, `frames.rs`, `idb.rs`, `media.rs`,
`autofill.rs`). Smoke: `-p rsmium --test processes`. Test servers only on 127.0.0.1.

## Key files
the broker in `rsm-host` (`crates/host`), `src/renderer/`,
`src/app/mod.rs`, `src/app/window.rs`, `src/app/permissions.rs` (site permissions per profile and the prompt queue), `src/commands.rs` (menus and shortcuts), `src/omnibox.rs`, `src/profile.rs`.
