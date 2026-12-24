# rsm-host-base

What the broker and the two crates split out of it share to launch and attend child processes. Split out of
`rsm-host` (docs/CRATE-SPLIT.md), below `rsm-gpuhost` and `rsm-mediahost`.

## Allowed dependencies
`rsm-sys`, `rsm-protocol` (`pruebas/capas.txt`). It must not reach the network, broker, profile, renderer or engine.

## Public interface
- `startup`: `wait` for a child's first messages with no wall-clock limit (`Limits`: no progress, CPU spent).
- `hang`: when to give a silent process up for hung (`Silence`, `Unacked`, `cpu`).
- `send`: `post` and `checked`, what every message to a renderer goes through (validation, control or in order).
- `inbox`: the queue to the interface thread (`Inbox`, `Waker`), re-exported as `rsm_host::inbox`.

## Security invariants
- A message the renderer would refuse is never sent: it is counted, and stops a debug build.

## How to test
`cargo test -p rsm-host-base` (fake children and clocks, no processes).

## Key files
`src/startup.rs`, `src/hang.rs`, `src/send.rs`, `src/inbox.rs`.
