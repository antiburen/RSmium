# Project rules

A web browser written from scratch in Rust, with the user experience of Chrome.
Chromium is a reference for architecture and behavior, never a dependency.

## Mandatory rules
1. **No third-party code.** Only `std` and internal crates. Nothing from crates.io, no copied or vendored code.
   Operating system APIs are allowed, through our own FFI declarations.
   Exception: third-party data (never code), with its origin and its license next to it:
   - `crates/url/data/public_suffix_list.txt`: Public Suffix List (MPL 2.0).
   - `crates/codecs/src/opus/{silk,celt}_tables.rs`: numeric tables from RFC 6716 and its reference
     implementation (BSD, notice reproduced in the header of each file).
   - `crates/codecs/src/mp3/tables.rs`: layer III tables of ISO/IEC 11172-3 and 13818-3 (Huffman, band widths,
     `pretab`, antialias, `slen`, MPEG-2 partitions and synthesis window) taken from minimp3 (CC0 1.0) and converted
     to our format; provenance in the header of the file.
   - `crates/codecs/src/aac/tables.rs`: AAC-LC tables of ISO/IEC 14496-3 (spectral and scalefactor Huffman codebooks,
     band offsets per sample rate, TNS band and order limits) taken from the AAC decoder of the Android Open Source
     Project, the one opencore-aac distributes (Apache 2.0, license text in `crates/codecs/src/aac/LICENSE-APACHE-2.0`)
     and converted to our format; provenance and copyright notices in the header of the file.
   - `crates/encoding/data/indices.bin` and `crates/encoding/src/tables.rs`: indexes and labels from the WHATWG
     Encoding Standard (CC BY 4.0, notice in `crates/encoding/data/AVISO.txt`).
   - `crates/pdf/src/names.rs`: PDF font encodings (ISO 32000-2 annex D), CFF standard strings (Adobe TN 5176)
     and the Adobe Glyph List (Adobe's BSD license); provenance in `crates/pdf/tools/gen_nombres.py`.
   - `crates/av1/src/tables*.rs` (AVIF phase 2): numeric tables from the AV1 specification (AV1 Bitstream &
     Decoding Process Specification, Copyright 2018 The Alliance for Open Media; licenses at aomedia.org/license,
     royalty-free patent license): default probabilities, quantizers and filter kernels, each with its section and
     the notice in the file header.
   - `crates/tls/src/rfc8448.rs` (test data only): handshake traces from RFC 8448 (Copyright (c) 2019 IETF Trust and the
     document authors, under the IETF Trust Legal Provisions; notice in the file header).
   The VP9 tables come from its specification document (each one names its section).
2. **Cryptography only in `rsm-crypto` and `rsm-tls`.** Our own cryptography lives only in those two crates, in safe
   Rust; it passes the RFC, NIST and Wycheproof vectors and is constant-time wherever it touches secrets (no branches or
   indices that depend on them; secrets are wiped when dropped). CNG and Schannel (`rsm-sys`) stay only as a temporary
   backend behind an interface that does not depend on the operating system, until each primitive has its own version.
   Randomness comes from the operating system through `rsm-sys`. Certificate validation is never disabled or made optional.
3. **`unsafe` only in a few isolated crates, one per reason**, listed in `CRATES_UNSAFE` (`crates/xtask/src/confinamiento.rs`):
   - `rsm-sys`: operating system calls (FFI), and nothing else.
   - `rsm-arch`: CPU instructions (prefetch, SIMD, and later things such as PCLMUL CRC). It never touches the operating
     system, so it works the same on Windows and Linux.
   - `rsm-jit-mem` (future, not created yet): executable memory for the JIT, never writable and executable at the same time.

   Every other crate inherits `unsafe_code = "forbid"` from the workspace lints, and `cargo x comprobar` rejects
   `unsafe` (and any `allow(unsafe_code)`) outside the list; every target root outside the list also carries
   `#![forbid(unsafe_code)]` (and each `lib.rs` `#![doc(test(attr(forbid(unsafe_code))))]`). FFI (`#[link]`, `extern`
   blocks) only in `rsm-sys`, no versioned linkable binaries, and build scripts only as approved, word for word. Each allowed crate keeps a small safe API (no caller can cause
   undefined behavior with valid Rust arguments), a `// SAFETY:` comment on every block, its own tests, and a security
   review on every change. Adding a crate to the list, or a new reason to an existing one, is a coordinator decision.
   SIMD only through `rsm_arch::simd`: a witness token that exists after the CPU has been detected, `simd_fn!` to declare
   the accelerated function (body in safe code), and loads and stores from references. No other route to intrinsics.
4. **All web input is hostile.** No panics, no unbounded recursion, no memory allocations
   dictated by a size declared in the input. Explicit limits in constants.
5. **Privacy by default.** No telemetry and no requests the user did not cause.
   Third-party cookies blocked, storage partitioned by top-level site, HTTPS first.
6. **Measured RAM.** Prefer arenas, u32 indexes and shared data. Caches have a budget in bytes.
7. **What is not supported is declared** in `docs/estado/`; it is not faked with stubs that pretend to work.
8. **Tests are not weakened to make them pass.** If the behavior changes, the code is fixed, not the test.
   Removing or relaxing checks, adding `#[ignore]` or `should_panic`, raising timeouts, limits or tolerances, adding
   retries, skipping cases per platform (`cfg`), changing expected values, deleting tests or lowering the minimums in
   `pruebas/minimos.txt` is only accepted when declared and justified in the submission report. `cargo x vigilar-pruebas`
   flags it on the diff. Every bug fix comes with its regression test, which fails without the fix.
9. **Tests do not depend on machine load.** Several agents build and test at the same time: a wall-clock
   timeout that passes on an idle machine fails on a loaded one. Budgets measure the process's CPU time or count
   work (steps, iterations, messages); tests wait for an event or a condition, not for some time to pass. If a
   clock is needed, the timeout is generous (tens of seconds; raising it is declared as rule 8 says) and does not
   change what the test
   proves: it checks the result, not how fast it arrives. `cargo x vigilar-pruebas` flags a new assertion that asks
   the wall clock for less than 60 s (`reloj-como-prueba`). A flaky test (`cargo x probar` marks it
   INESTABLE when it reruns it alone) is a bug that gets fixed, never ignored or retried.
10. **Every change stays within its scope.** Many agents work at the same time on copies of the same code: a
   sweeping change collides with all of them. Without an explicit assignment from the coordinator, nothing is run
   that rewrites files outside what the task touches: `cargo fmt` without a file, `cargo fix`, `cargo clippy --fix`,
   global renames or scripts that walk file trees. Formatting is applied file by file (`rustfmt --edition 2024 <file>`)
   and only to new files or to those not listed in `pruebas/formato-pendiente.txt`; reformatting the list is done in
   one go, when the coordinator decides. A script that modifies files is first tested on a copy in a temporary
   folder and never empties or rewrites a whole file without saving the original first. Every submission lists the
   files it touches and why; anything outside that list is discarded on merge. A lost file is
   recovered from the repository, not rewritten from memory. `cargo x vigilar-alcance` flags it on the diff.

11. **Each piece is exhausted before adding technology.** Every component must be state of the art and perform
   spectacularly with the techniques it already has. Only when measurements show it has nothing more to give is new
   technology added on top (a JIT for JavaScript or WebAssembly, a compiler, hardware acceleration, an extra security
   mechanism...). This applies equally to performance, security, memory and anything else: a proposal to add such a
   layer comes with the numbers showing the current piece is exhausted.

## Working
- Architecture and dependencies between crates: `docs/ARCHITECTURE.md`.
- Workflow at scale (crate sheets, `cargo x comprobar`, `cargo x probar afectado`, status per area):
  `docs/ARCHITECTURE.md`, "How to work on the project at scale".
- Before calling something done: `cargo x comprobar` and `cargo x probar afectado <paths>`.
