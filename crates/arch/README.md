# rsm-arch

CPU instructions behind safe APIs: cache prefetch hints and SIMD. One of the few crates allowed to use `unsafe`
(RULES, rule 3), and only for CPU instructions: nothing from the operating system (that is `rsm-sys`), so it
works the same on Windows and Linux.

## Allowed dependencies
None, not even `std` (`#![no_std]`). Layer 0: any crate may depend on it.

## Public interface
- `prefetch_read(slice, index)`: asks the CPU to bring the cache line holding `slice[index]` into every cache
  level. A hint: it changes nothing observable, never panics and does nothing when `index` is out of range.
  `prefetcht0` on x86_64 (SSE is baseline, no detection). aarch64 (`prfm`) is pending: `core::arch::aarch64::_prefetch`
  is still unstable and the toolchain has no aarch64 target installed to build and test `asm!`; until then it is
  a no-op there, as on every other architecture. Measure before using it in a hot loop.
- `simd` (x86_64): the only way to x86_64 intrinsics. `Ssse3`/`Sse41`/`Avx2` witness tokens that only exist after
  detecting the CPU (`src/cpu.rs`: `CPUID` and `XGETBV` from `core::arch`, with the same rules as
  `std::arch::is_x86_feature_detected!`, OS support for AVX state included; `tests/deteccion.rs` compares both), the
  `simd_fn!` macro (body in safe code) and loads and stores from references (`load128`, `store256`...,
  `chunk`/`chunk_mut` to take them from a slice without panicking).

## Security invariants
- `#![no_std]` with no `extern crate` at all: no file system, network, processes or environment. No FFI, no `#[path]`, no `include` of any kind (checked by `cargo x comprobar`).
- `#![deny(unsafe_op_in_unsafe_fn)]`, and clippy denies `undocumented_unsafe_blocks` and `missing_safety_doc`:
  every `unsafe` block carries `// SAFETY:` and sits behind a safe function, so no caller can cause undefined
  behavior with valid Rust arguments.
- `simd`: an accelerated function can only be called with the witness token for its feature; the `unsafe` of
  the call lives in the macro, inside this crate. A token cannot be built outside `detect()`. Each arm of
  `simd_fn!` fixes the token and its feature together; there are no exported helper macros that take a feature.
- Loads and stores only take references to arrays of exactly the register size (sealed traits).
- No operating system calls, no FFI, no exported or placed symbols, no executable memory (that will be
  `rsm-jit-mem`); `cargo x comprobar` bans those constructs here (`CRATES_UNSAFE`, `crates/xtask/src/confinamiento.rs`).
- Every change gets a security review.

## How to test
`cargo test -p rsm-arch` (prefetch never panics and changes nothing; SIMD kernels and tokens on this CPU; doc
tests check that `unsafe` in a `simd_fn!` body, forging a token, an unknown token and the old helper macros with
any feature do not compile). Callers' tests (the VP9
kernels in `rsm-codecs`) compare every SIMD path against the scalar one.

## Key files
`src/prefetch.rs`, `src/simd.rs`, `src/cpu.rs`.
