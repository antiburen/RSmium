# rsm-js

JavaScript engine: lexer, parser, bytecode compiler, virtual machine, garbage collector, builtins,
RegExp, `Intl` and ES modules. It knows nothing about the DOM: the embedder exposes its objects through
host functions and classes. The base (value, strings, numbers, BigInt, Unicode) lives in `rsm-js-base`, the
front end (lexer, AST, parser, RegExp) in `rsm-js-syntax` and the bytecode compiler in `rsm-js-compiler`; this
crate re-exports `Value`.

## Allowed dependencies
`rsm-js-base`, `rsm-js-syntax`, `rsm-js-compiler`, `rsm-shmem` (`SharedArrayBuffer`).

## Public interface
- `Runtime` with `Limits`: `eval`, modules (`compile_module`, `link_module`, `evaluate_module`), realms,
  microtasks, time budget and `InterruptHandle`.
- `Value`, `Rooted`, `ClassBuilder`, `CallInfo`, `JsError`, `DynamicImport`, `ModuleId`.
- WebAssembly memory: `wasm_memory_buffer`, `with_wasm_buffer_lent`, `with_wasm_loans` and `lend_more` (they always lend and give back),
  `wasm_buffer_detach`, `is_wasm_memory_buffer`; `poll_interrupt` for long-running host code.
- `SharedArrayBuffer`: `expose_shared_array_buffer` (only with `crossOriginIsolated`), `set_can_block`/`can_block`
  (`Atomics.wait`), `set_shared_budget`, `shared_array_buffer` and `shared_memory_of` (the same memory in another thread).
- Bytes of a `BufferSource`: `buffer_bytes`/`buffer_bytes_mut` do not give those of a `SharedArrayBuffer`. Each web
  API decides according to its Web IDL: without `[AllowShared]`, `TypeError` (`is_shared_source`); with it,
  `allow_shared_bytes` (copy), `allow_shared_len` and `allow_shared_write`.
- Values a host keeps outside the heap without rooting them by itself: `add_embedder` (an `Embedder`),
  `embed`/`embedded`/`unembed` (`Slot`). In a full collection the embedder is asked, to a fixed point with
  `WeakMap`s, which of its slots what it has that is reached retains; then it forgets the rest. Without
  embedders the collection does nothing more.

## Security invariants
- Every script is hostile: limits on memory, stack, nesting and realms; RegExp with a step
  budget; interruption by time or from another thread. Never a panic caused by page input.
- No JIT and no code generated at run time (the renderer forbids it).
- The GC only frees what no root reaches; whatever the host holds goes in `Rooted`, or in a `Slot` that its
  `Embedder` retains. In doubt (a minor collection, an embedder that cannot look) every slot is a root; a
  freed `Slot` never yields another's value.
- A WebAssembly memory ArrayBuffer cannot be detached by JS (transfer); while its bytes are
  lent to WebAssembly it looks detached (length 0) on every path, and it does not count towards the JS heap.
- A `SharedArrayBuffer` cannot be detached and does not grow; its bytes live in `rsm-shmem` (never in the buffer's
  `Vec`, so the typed array fast paths do not see them) and are charged to the budget the host gives. Its bytes
  bring the collection forward like those of an ArrayBuffer, and before the `RangeError` for the budget a
  collection runs. `Atomics.wait` is interrupted by `InterruptHandle` and the time budget.

## How to test
`cargo test -p rsm-js` (`tests/hostile.rs` takes about 30 s). test262: `cargo x suites --solo test262`
with `RSM_TEST262_DIR` (minimums in `pruebas/minimos.txt`). Smoke: `-p rsm-js --test lang`.

## Key files
`src/interp.rs`, `src/fast.rs`,
`src/heap.rs`, `src/runtime.rs`, `src/api.rs`, `src/builtins/`, `src/intl/`,
`src/embed.rs` (embedder slots), `src/modules.rs`, `src/lazy.rs` (host class accessors create their two functions on first read: the slot
holds a pending cell, and `Runtime::own` is the only place that reads an accessor pair). test262 runner:
`examples/test262.rs`.
