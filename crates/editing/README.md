# rsm-editing

The engine's text editing: a field's editor with undo (`edit`), its line layout
(`fieldtext`), the state of form controls and form submission (`forms`), and selection, find
in page and copy (`selection`). Split out of `rsm-engine` (docs/CRATE-SPLIT.md); the engine uses it
through its usual paths (`crate::forms`...) and re-exports its limits in `rsm_engine::limits`.

## Allowed dependencies
`rsm-css`, `rsm-dom`, `rsm-url`, `rsm-text`, `rsm-layout`, `rsm-strings` (validation messages) (in tests,
`rsm-html`). It must not reach, not even indirectly, JavaScript, the web API or the network (`prohibido rsm-editing`
in `pruebas/capas.txt`).

## Public interface
`limits` (`MAX_FIELD`, `MAX_UNDO`, `MAX_FORM_BODY`, `MAX_MATCHES`, `MAX_COPY`, re-exported by
`rsm_engine::limits`). Everything else is internal to the engine.

## Security invariants
- Bounded hostile input: fields of at most `MAX_FIELD` (2 MiB), `MAX_UNDO` undo steps,
  form bodies of `MAX_FORM_BODY` (4 MiB), `MAX_MATCHES` matches and `MAX_COPY` (4 MiB)
  copied.
- Password and address autofill (`autofill.rs`) stays in the engine and uses `forms` through the
  same interface.

## How to test
`cargo test -p rsm-editing`; through `rsm-engine` (forms, editing, selection) and the `wpt-engine` suite
(`uievents`, `pointerevents`).

## Key files
`src/forms.rs`, `src/edit.rs`, `src/selection.rs`, `src/fieldtext.rs`, `src/limits.rs`, `src/util.rs`.
