# rsm-js-compiler

Compiler of the JavaScript engine: it walks the `rsm-js-syntax` tree and produces bytecode per function,
with scopes and captured variables already resolved, constants, exception tables and positions for
errors. It includes lazy compilation of functions and compilation of `eval`. Split out of `rsm-js`
(docs/CRATE-SPLIT.md); embedders keep using `rsm-js`.

## Allowed dependencies
`rsm-js-base`, `rsm-js-syntax`.

## Public interface
None for embedders: the bytecode format (`bytecode`) and the compiler (`compiler`) are
internal to rsm-js (`#[doc(hidden)]`), for the VM.

## Security invariants
- The bytecode produced here is the interpreter's only input: the constant, jump and variable
  indices it emits must always be in range.
- Never a panic for a program the parser accepts, however large or deeply nested.

## How to test
It has no tests of its own: it is tested by `cargo test -p rsm-js` and test262 (`cargo x suites --solo test262`).

## Key files
`src/compiler.rs`, `src/compile_expr.rs`, `src/compile_stmt.rs`, `src/bytecode.rs`.
