# rsm-dom

Arbol DOM en arena con identificadores generacionales, arboles de sombra con slots y arbol aplanado.

## Dependencias permitidas
Ninguna.

## Interfaz publica
- `Document`, `Node`, `NodeId`, `NodeData`, `Element`, `Attribute`, `Namespace`, `QuirksMode`.
- Recorridos `Children`, `Descendants`, `Ancestors`, `FlatChildren`.
- `ShadowRoot`, `ShadowMode`, estado de custom elements, `Atom`.

## Invariantes de seguridad
- Un `NodeId` de un nodo liberado nunca resuelve a otro nodo.
- Todos los recorridos son iterativos: la profundidad la decide la pagina.
- Limites de atomos (`MAX_ATOMS`, `MAX_ATOM_BYTES`).

## Como probarlo
`cargo test -p rsm-dom`. Lo cubren en el humo `rsm-html --test api` y `rsm-webapi --test dom`.

## Archivos clave
`src/lib.rs` (tipos y operaciones), `src/tree.rs`, `src/shadow.rs`, `src/atom.rs`, `src/ids.rs` (indice de `id`).
