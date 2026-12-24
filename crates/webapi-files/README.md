# rsm-webapi-files

What the web API adds for files of the computer: `FileList`, `input.files`, `showPicker()`, the file chooser of an
`input type=file` with its events, and `FileReaderSync` in workers.

## Allowed dependencies
`rsm-dom`, `rsm-js`, `rsm-webapi-host`, `rsm-webapi-core` (`pruebas/capas.txt`). `rsm-webapi-core` reaches it through
its table of areas.

## Public interface
`register`, `input_members` (what `HTMLInputElement` gains), `choose` (ask for the chooser) and `chosen` (what the
user chose).

## Security invariants
- A document only knows of each file its name, size, type, date and permission number: never a path.
- The chooser needs a recent gesture of the user, checked here and again by the browser.
- `FileReaderSync` exists only in dedicated and shared workers: a window never waits for a disk.

## How to test
`cargo test -p rsmium --test file_input --test file_hostile`.

## Key files
`src/lib.rs`.
