# rsm-dom

Arena-based DOM tree with generational identifiers, shadow trees with slots and flat tree.

## Allowed dependencies
None.

## Public interface
- `Document`, `Node`, `NodeId`, `NodeData`, `Element`, `Attribute`, `Namespace`, `QuirksMode`.
- Traversals `Children`, `Descendants`, `Ancestors`, `FlatChildren`.
- `ShadowRoot`, `ShadowMode`, custom element state, `Atom`.

## Security invariants
- A `NodeId` of a freed node never resolves to another node.
- All traversals are iterative: the depth is decided by the page.
- Atom limits (`MAX_ATOMS`, `MAX_ATOM_BYTES`).

## How to test
`cargo test -p rsm-dom`. Covered in the smoke tests by `rsm-html --test api` and `rsm-webapi --test dom`.

## Key files
`src/lib.rs` (types and operations), `src/tree.rs`, `src/shadow.rs`, `src/atom.rs`, `src/ids.rs` (`id` index).
