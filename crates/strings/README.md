# rsm-strings

The browser's interface strings, in Spanish and English: constants and functions that only use primitive
types. Split out of `rsmium` (`src/strings.rs`, docs/CRATE-SPLIT.md) so that the renderer, the broker and the
application can share them without depending on one another. Strings that need broker types (network,
processes, tabs) remain in `rsmium::strings`, which re-exports all of this.

## Allowed dependencies
None.

## Public interface
String constants (`&Text`, holding both versions; they are used as a `&str` in the current language) and the
functions that compose them (`err_dns`, `bytes`, `dl_progress`...). The language is global to the process:
`set_lang`, `lang`, `Lang::from_ui_languages` (like Chrome: Spanish if Windows is in Spanish; English otherwise)
and `ENV_LANG`, through which the browser passes it to its child processes (`set_lang_from_env`). `ALL` lists
every constant.

When adding a string: both versions, the English one with Chrome's wording when it exists.

## Security invariants
- No dependencies: the sandboxed renderer can use it without linking anything from the broker.
- Strings that include page data (hosts, origins) receive it already as text; whoever
  displays them decides how to escape them.

## How to test
`cargo test -p rsm-strings` (they check that no string is missing or left untranslated in any language); the
`rsmium` tests use it.

## Key files
`src/lib.rs`, `src/tests.rs`.
