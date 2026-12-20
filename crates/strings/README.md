# rsm-strings

The browser's interface strings (Spanish): constants and functions that only use primitive types.
Split out of `rsmium` (`src/strings.rs`, docs/CRATE-SPLIT.md) so that the renderer, the broker and the
application can share them without depending on one another. Strings that need broker types (network,
processes, tabs) remain in `rsmium::strings`, which re-exports all of this.

## Allowed dependencies
None.

## Public interface
String constants and the functions that compose them (`err_dns`, `bytes`, `dl_progress`...).

## Security invariants
- No dependencies: the sandboxed renderer can use it without linking anything from the broker.
- Strings that include page data (hosts, origins) receive it already as text; whoever
  displays them decides how to escape them.

## How to test
`cargo test -p rsm-strings`; the `rsmium` tests use it.

## Key files
`src/lib.rs`.
