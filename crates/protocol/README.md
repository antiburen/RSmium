# rsm-protocol

Binary messages between the browser and the renderers (`ToRenderer`, `ToBrowser`) and with the media
process (`ToMedia`, `FromMedia`), fully validated on decoding.

## Allowed dependencies
None.

## Public interface
`ToRenderer`, `ToBrowser`, `PROTOCOL_VERSION`, `limits`, the types in `types`, `media`, `autofill`, and
`wire` (`Wire`, `Reader`, `Writer`, macros `wire_enum!`, `wire_struct!`, `wire_unit_enum!`).

## Security invariants
- Decoding validates lengths, UTF-8, tags, booleans, finite numbers, trailing bytes and
  semantic limits. A message that decodes is not thereby legitimate: the browser checks that
  the page, document and request belong to the renderer.
- Tags per area: each message enum declares its ranges (`// rango A..=B: area`) next to it.
  A new message takes the next free tag in its area; a new area reserves a block of 100
  starting at 200. `cargo x comprobar` rejects duplicate tags, overlapping ranges and out-of-range
  tags. Changing an existing tag requires bumping `PROTOCOL_VERSION`.

## How to test
`cargo test -p rsm-protocol` (round trip of every message and malformed input). Smoke:
`-p rsm-protocol --lib`.

## Key files
`src/msg.rs` (messages and ranges), `src/types.rs`, `src/wire.rs`, `src/media.rs`, `src/tests.rs`.
