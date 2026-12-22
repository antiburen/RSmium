# rsm-sys

Operating system calls, one of the few crates allowed to use `unsafe` (RULES, rule 3; CPU instructions live in
`rsm-arch`): in-house FFI to Win32 behind safe APIs. Windows, IPC and shared memory,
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
- `media`: decoding through Media Foundation and audio output through WASAPI.
- `webauthn`: passkeys through the system's `webauthn.dll`, loaded on first use, behind the `Authenticator` trait
  (cancellable; absent DLL means no provider). The window that owns the dialog comes from `window`
  (`passkey_owner`).
- `system`, `time`: system information and clocks.
- `alloc`: an allocator that counts live memory and its peak, to measure in test binaries what something really

  takes.


## Security invariants
- Every `unsafe` block carries `// SAFETY:` and sits behind a safe function: no caller
  can cause undefined behavior with valid Rust arguments.
- No in-house cryptography (RULES, rule 2).
- Handles that cross into another process are duplicated with minimal access rights.

## How to test
`cargo test -p rsm-sys` (sandbox, media and audio on the real system; nothing is audible: audio goes to a
null sink). Not directly in the smoke level: it is covered by `rsmium --test processes`.

## Key files
`src/sandbox.rs`, `src/process.rs`, `src/ipc/`, `src/tls.rs`, `src/media/`, `src/window/`, `src/w32/`
(FFI declarations).
