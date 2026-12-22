# rsm-webapi-coord

Cross-tab coordination for scripts: `BroadcastChannel` and Web Locks (`navigator.locks`, only in secure
contexts). The JavaScript API (`coord.js`) is installed on first use, like IndexedDB; message distribution and
the lock queues are handled by the browser (`rsm_host::coord`), which is reached through `Host::coord_send` and
answers with `CoordEvent`. The core (`rsm-webapi-core`) calls it through its hooks (`areas.rs`) and the
`rsm-webapi` facade registers it.

## Allowed dependencies
`rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`.

## Public interface
None for embedders: whatever is marked `#[doc(hidden)]` is internal to rsm-webapi.

## Security invariants
- The scope (profile, partition and origin) is set by the browser from the document; the renderer only picks
  channel and request numbers, which are valid only inside its own document or worker.
- Messages are cloned when sent and rebuilt when received; whatever cannot be rebuilt gives `messageerror`.
  Every delivered message is acknowledged (`Delivered`) so the browser can keep count of what is pending and stop
  sending to whoever does not consume it.
- The inbox is bounded and is drained in batches of tasks.
- A document with open channels, locks or requests does not enter the back/forward cache.

## How to test
`cargo test -p rsm-webapi --test coord`, `cargo test -p rsm-host coord` and, with real processes,
`cargo test -p rsmium --test coord`.
