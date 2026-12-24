# rsm-files

The files the user chooses for a page, on the browser side: what each one is, the permission to read it and the
reading itself. A renderer never names or receives a path.

## Allowed dependencies
None (`pruebas/capas.txt`). Used by the broker only. The system dialog is in `rsm-sys`; `rsm-host` routes the
messages.

## Public interface
- `describe` (one file) and `folder` (a whole folder, cancellable, with a limit of files and depth): a `Chosen` with
  name, relative path, size, date and type.
- `Grants`: a number per chosen file, valid only for the owner that got it.
- `assemble` (`Part`: bytes or a range of a chosen file) and `Readers`, the threads that read.
- `mime` (the type by extension) and `extensions` (the dialog filter for an `accept` attribute).

## Security invariants
- A file is read only as it was when chosen: if its size or date changed, or it is gone, the read fails.
- A read never gives more or less than asked.
- A slow disk stops neither the interface nor other pages: reading has its own threads, with a limit per owner.

## How to test
`cargo test -p rsm-files` (files in a temporary folder of its own).

## Key files
`src/walk.rs` (description and folders), `src/read.rs` (ranges and threads), `src/grants.rs`, `src/mime.rs`.
