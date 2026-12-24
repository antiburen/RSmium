# rsm-webapi-tasks

Scheduling and notices for scripts, in windows and workers: `scheduler.postTask`/`yield` with
`TaskController` and `TaskSignal` (`scheduler.js`), `Observable` and `EventTarget.when` (`observable.js`),
`ReportingObserver` with the Content Security Policy reports (`reporting.js`) and `requestAnimationFrame` in
dedicated workers (`frames.js`). Each script runs on first use. The `rsm-webapi` facade registers it and
hands it the reports.

## Allowed dependencies
`rsm-js`, `rsm-webapi-core`.

## Public interface
None for embedders: whatever is marked `#[doc(hidden)]` is internal to rsm-webapi.

## Security invariants
- The scripts capture what they use before the page can change it, and receive only the primitives they need
  (event loop queues, abort signals, trusted events).
- The page cannot cancel the internal timers.
- Kept reports and the queue of each observer are bounded.

## How to test
`cargo test -p rsm-webapi --test tasks` and the trap tests in `cargo test -p rsm-engine --test internal`.
