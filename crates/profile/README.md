# rsm-profile

The browser profile, for the broker only: the encrypted profile folder and files, partitioned
`localStorage`, saved passwords and addresses (with CSV import and the generator), downloads and
interface language. Split out of `rsmium` (docs/CRATE-SPLIT.md); `rsmium` re-exports each module under
its usual name (`rsmium::profile`, `rsmium::storage`, `rsmium::passwords`...).

## Allowed dependencies
`rsm-sys`, `rsm-url`, `rsm-protocol`. It must not reach, even indirectly, the renderer, the engine or the
web API (`prohibido rsm-profile` in `pruebas/capas.txt`): profile data is never linked with code
that processes pages.

## Public interface
`profile`, `storage`, `passwords`, `downloads`, `locale` (used by `rsmium`).

## Security invariants
- Everything except the settings is encrypted with DPAPI and writes are atomic (`src/profile.rs`); in
  incognito the profile is not written.

## How to test
`cargo test -p rsm-profile`; through `rsmium`: `cargo test -p rsmium` (`autofill`...).

## Key files
`src/profile.rs`, `src/storage.rs`, `src/passwords/store.rs`, `src/downloads.rs`, `src/locale.rs`.
