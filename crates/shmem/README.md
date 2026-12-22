# rsm-shmem

Memory shared between threads in safe Rust: the store of a JS `SharedArrayBuffer` and of a WebAssembly
`shared` memory, which the page and its workers read and write at the same time.

## Allowed dependencies
None. Used by `rsm-js` (`SharedArrayBuffer`, `Atomics`) and `rsm-wasm` (shared memories, 0xFE prefix).

## Public interface
- `SharedMemory`: `new(len, max)`, `with_budget` (charges a `Budget`), `grow_to` (up to a size),
  `grow_by` (from the current size, under the same lock), `len`, `max_len`.
- Plain unaligned accesses of 1 to 8 bytes: `read`, `write`; in blocks: `read_into`, `write_from`, `fill`,
  `copy_within` (like `memmove`).
- Aligned atomics (`SeqCst`): `atomic_load`, `atomic_store`, `rmw` (`Rmw::Add/Sub/And/Or/Xor/Xchg`),
  `cmpxchg`; `aligned(addr, n)` for the caller to check alignment.
- Waits: `wait` (with a timeout and a function that says whether to stop), `notify`, `poke`, `waiting`.
- `chunk_bytes(len)`: bytes that `len` visible bytes really take up, to charge them before creating or growing.

## Security invariants
- `#![forbid(unsafe_code)]`. The bytes are `AtomicU64` words: two threads writing at once are never a data
  race in Rust; they read torn values, as the JS and WebAssembly memory model allows. A store of less than a
  word changes it with `compare_exchange` and does not overwrite the neighboring bytes.
- 64 KiB chunks reserved on growth, never the maximum at once, and they do not move: growing does not
  invalidate anything another thread is reading. The visible size is published after reserving.
- Every access checks its range (`None` outside); addresses that overflow also give `None`.
- With `with_budget`, the structure, its chunk table (two levels, reserved as it grows) and the chunks are
  charged before being reserved: empty memories with a huge maximum also stop at the cap.
- `wait` checks the value and joins the list under the lock of `notify` (no wakeup is lost), and checks every
  20 ms and after each `poke` whether it has been interrupted, so that a terminating worker does not hang.

## How to test
`cargo test -p rsm-shmem`: random accesses against a `Vec<u8>`, overlapping copies, growth while another
thread reads, additions and neighboring bytes from 8 threads, `wait`/`notify` and the interruption of a wait.

## Key files
`src/lib.rs`.
