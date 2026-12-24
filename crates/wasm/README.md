# rsm-wasm

In-house WebAssembly: a complete binary-format decoder and validator and an interpreter without JIT
(translation to register-based code). The JavaScript binding lives in `rsm-wasm-js` (`docs/estado/wasm.md`).

## Allowed dependencies
`rsm-shmem` (shared memory of threads). `#![forbid(unsafe_code)]`.

## Public interface
- `decode(bytes) -> Result<Module, Error>` (decodes and validates) and `validate(bytes)`.
- `compile(bytes) -> Arc<CompiledModule>` (validates and translates) and `Store`: instantiation with imports,
  calls (`Store::call`), tables, memories, globals, tags and exceptions; the embedder provides a `Host`
  (imported functions and interruption).
- `Module`: types, imports, exports, functions, tables, memories, globals, tags,
  segments, bodies and custom sections, already validated.
- `types`: value and reference types (with GC and `exnref`) and the subtyping relation.
- Threads: `Store::adopt_shared_memory`/`shared_memory` (give the same `SharedMemory` to another thread),
  `CompiledModule::uses_shared_memory` and `Host::can_block` (whether `memory.atomic.wait` can block here).
- Freeing what nothing reaches: `Store::mark_start` (roots: what is running, what is pinned and the host's
  GC roots), `mark`/`mark_run` over `Node`s (`Marks::take_fresh` tells the host what of its own is now
  reached), and `sweep`. Instances, functions, memories, tables, globals, tags, exceptions and GC objects
  nobody reaches are dropped, their budget returned and their slots reused; `generation` tells a reused slot
  apart, `pin` holds what nothing refers to yet and `gc_hold` protects a wrapped GC object from the
  collector that runs during execution without making it a root.
- `limits`: the limits of the WebAssembly JS API and our own (block depth, operand stack).

## Security invariants
- Every module is hostile: no panics, no recursion (explicit operand and control stacks), size
  limits like those of browsers (`limits.rs`). No allocation depends on a declared count without
  first checking that those bytes are actually there.
- GC: the heap has a cap (`MAX_GC_HEAP_BYTES`) that is checked before allocating; the collector does not recurse.
- `MemoryBudget` (shared per process) covers memories, tables and the GC heap: it is charged before allocating
  and refunded when a grow fails, on collection, when the `Store` is dropped and when an instantiation fails,
  without leaking anything (before the segments of imported tables and the start function), and on
  `sweep`. Whatever the host keeps from `Val::AnyRef` must be protected with `Store::gc_root`.
- While code runs, the value stack is scanned conservatively: anything that looks like a reference keeps
  what it names.
- Legacy exceptions and `exnref` are not mixed in one module (as the proposal requires).
- Execution: every memory and table access is checked; calls without Rust recursion (frames in the
  store), with limits on frames, value stack and host re-entries; a step budget
  proportional to the work done so execution can be interrupted. Slot indices are masked to a fixed window of the
  frame (the translator guarantees they fit), without `unsafe`.

## How to test
`cargo test -p rsm-wasm` (`tests/hostile.rs` with mutations that are also executed, `RSM_FUZZ_ITERS` raises
the iteration count; `tests/exec.rs`: traps, interruption, re-entry, host exceptions; `tests/fusions.rs`: each
fusion of the translator against the instructions it replaces). Benchmarking:
`cargo run --release -p rsm-wasm --example bench -- <module.wasm> <export> [args]`; with `--features perfil`
it counts the internal instructions executed and the most frequent pairs (`Store::profile`, for measurement only). Official
suite: `cargo run --release -p rsm-wasm --example wast -- <WebAssembly/spec root>` (or
`cargo x suites --solo wasm-spec` with `RSM_WASM_SPEC_DIR`); minimums in `pruebas/minimos.txt`. The
`.wast` and WAT reader is in-house (`examples/wast/`). Not part of the smoke level.

## Key files
`src/decode.rs` (sections, types and constant expressions), `src/validate.rs` (function bodies),
`src/ops.rs` (instructions), `src/compile.rs` (translator), `src/ins.rs` (internal code), `src/exec.rs`
(interpreter), `src/simd.rs`, `src/gc.rs` (GC heap and collector), `src/store.rs` (store, linking and instantiation), `src/types.rs`,
`src/limits.rs`. Suite runner: `examples/wast/`.
