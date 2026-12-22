# rsm-sys

The only crate with `unsafe`: in-house FFI to Win32 behind safe APIs. Windows, IPC and shared memory,
processes and sandbox, TLS (Schannel), CNG (hashes and randomness), DPAPI, Media Foundation and WASAPI.

## Allowed dependencies
None (only `std`). It is the base: it cannot depend on any other crate in the workspace.

## Public interface
- `window`: windows with a custom frame, events and system dialogs.
- `ipc`: channels with framed messages and shared-memory sections.
- `process` and `sandbox`: launching renderers and media processes with a restricted token, AppContainer and
  minimal capabilities. Every process is launched through `sandbox::launch` (clippy forbids `Command::new`).
- `tls`, `crypto`: TLS connections and CNG primitives (MD5 only for checking conformance vectors);
  certificate validation is never disabled.
- `simd`: the only way to x86_64 intrinsics. `Ssse3`/`Sse41`/`Avx2` witness tokens that only exist after detecting the
  CPU, the `simd_fn!` macro (body in safe code) and loads and stores from references.
- `media`: decoding through Media Foundation and audio output through WASAPI.
- `system`, `time`: system information and clocks.

## Security invariants
- Every `unsafe` block carries `// SAFETY:` and sits behind a safe function: no caller
  can cause undefined behavior with valid Rust arguments.
- No in-house cryptography (RULES, rule 2).
- `simd`: an accelerated function can only be called with the witness token for its feature; the `unsafe` of the
  call lives in the macro, inside this crate.
- Handles that cross into another process are duplicated with minimal access rights.

## How to test
`cargo test -p rsm-sys` (sandbox, media and audio on the real system; nothing is audible: audio goes to a
null sink). Not directly in the smoke level: it is covered by `rsmium --test processes`.

## Key files
`src/sandbox.rs`, `src/process.rs`, `src/ipc/`, `src/tls.rs`, `src/media/`, `src/window/`, `src/w32/`
(FFI declarations).
