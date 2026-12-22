# rsm-js-syntax

Front end of the JavaScript engine: on-demand lexer over UTF-16, syntax tree, parser
with early errors (scripts, modules and lazily compiled functions) and regular expressions (pattern
parsing and matching engine). Split out of `rsm-js` (docs/CRATE-SPLIT.md); embedders keep
using `rsm-js`.

## Allowed dependencies
`rsm-js-base`.

## Public interface
None for embedders: everything is internal to rsm-js (`#[doc(hidden)]`), for the compiler and the VM.

## Security invariants
- All source is hostile: bounded nesting (the limit set by the VM), no unbounded recursion and never a
  panic caused by page input; errors are `SyntaxError` with line and column.
- Regular expressions have a step budget: a pattern that exhausts it fails instead of hanging.

## How to test
`cargo test -p rsm-js-syntax` (`src/parser_tests.rs`). The integration tests and test262 remain in
`rsm-js`.

## Key files
`src/parser.rs`, `src/lexer.rs`, `src/ast.rs`, `src/regexp.rs`.
