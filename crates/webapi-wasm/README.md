# rsm-webapi-wasm

The WebAssembly JS API for scripts, on top of `rsm-wasm`: `WebAssembly.Module/Instance/Memory/Table/Global/Tag/
Exception`, `compile`, `instantiate`, `validate`, `compileStreaming`, `instantiateStreaming` and the
`CompileError`, `LinkError` and `RuntimeError` errors. A web API area: the core (`rsm-webapi-core`) calls it through
its hooks (`areas.rs`) and the `rsm-webapi` facade registers it in windows and workers.

## Allowed dependencies
`rsm-wasm`, `rsm-js`, `rsm-webapi-core`.

## Public interface
None for embedders except `wasm::set_memory_cap` (set by the renderer): whatever is marked `#[doc(hidden)]`
is internal to rsm-webapi.

## Security invariants
- The WebIDL surface is written in JS (`src/wasm.js`), on top of native functions that only that code receives and that the
  page cannot see.
- The glue holds no JavaScript value by itself: wrappers, imported functions, `externref` values and
  `ArrayBuffer`s are in `rsm_js` embedder slots, and in every full collection the realm's tracer and the
  script decide together, to a fixed point, what is still reached (cycles across both sides included;
  `WeakRef`, `WeakMap` and `FinalizationRegistry` are resolved afterwards). When the store is out (code
  running) or cannot be looked at, everything is kept. A realm that never creates a WebAssembly object
  registers no tracer.
- A per-process budget (min(4 GiB, 1/4 of RAM), set by the renderer) covers memories, tables, the
  GC heap and compiled modules (before compiling, twice the input size; afterwards, what they
  actually take up); it is charged before allocating and, if it does not fit, `grow` returns -1 (or
  `RangeError` from JS, without detaching the buffer) and creating, compiling or instantiating throws `RangeError`. Per realm, at
  most 10,000 modules and 10,000 instances alive. What is reserved counts as memory pressure for the
  collector; after a refusal from JS, one collection and one retry, and not again until something more has
  been reserved. `memory.grow` run by WebAssembly itself does not collect: it returns -1.
- A memory's bytes live in its `ArrayBuffer` (marked as WebAssembly) and are lent to the store while
  WebAssembly runs (`Runtime::with_wasm_loans`); on each call to a JS import they are shown and
  lent again (`show_wasm_loans`), and memories that JS has made visible inside (another instance
  created there) are lent as well on return (`lend_more`). They are never copied or lost.
- The glue code reads internal data by index (no destructuring, `...` or `for of`) and reacts to its
  promises without going through `constructor` or `Symbol.species`. The natives do not trust it: they only accept the exact
  handles of tables, memories, globals, tags, functions and exceptions that JS has received, of the type
  the module asks for. A handle carries how many times its slot has been freed, so an old one never names
  what lives there now.
- Compiling and instantiating follow the CSP (`'wasm-unsafe-eval'` or `'unsafe-eval'` in `script-src`, or in
  `default-src` if there is none; `script-src-elem` does not count), in workers too. The `buffer` of a shared
  memory is a `SharedArrayBuffer` (the same one until it grows), with or without `crossOriginIsolated`; only with it
  can the memory or that buffer be posted or cloned (`DataCloneError` for the sender otherwise, as Chrome);
  `memory.atomic.wait` on the main thread traps. A `Module` (shared memory or not) does not need isolation;
  while it travels in a message it is charged separately, even if whoever sent it dies, and if it does not fit
  it is a `DataCloneError`. For memories, both the creator and, separately, the receiver (the core and the
  area) check isolation.
- Traps are `RuntimeError`; interruptions and the JS time budget stop WebAssembly just as they
  stop a script; JS exceptions cross WebAssembly and come back to JS intact.

## How to test
Through the facade: `cargo test -p rsm-webapi --test wasm` and the WPT `wasm/jsapi` suite.

## Key files
`src/wasm.rs` (state, natives, memory lending, conversions), `src/wasm.js` (WebIDL).
