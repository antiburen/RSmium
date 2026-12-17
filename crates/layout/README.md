# rsm-layout

Layout incremental: bloque, inline, flotados, posicionamiento, flexbox, grid, tablas y multicolumna,
con consultas de geometria, orden de pintado y deteccion de punteria.

## Dependencias permitidas
`rsm-dom`, `rsm-css`, `rsm-text`.

## Interfaz publica
`Layout` (`new`, avisos como `node_changed`, `update`, `set_scroll`), `Frag`, `Line`, `PaintItem`,
`Hit`, `ScrollMetrics`, `TextPosition`, `limits`.

## Invariantes de seguridad
- Arboles y estilos son de la pagina: recorridos iterativos, tamanos acotados por `MAX_LEN` y limites
  de `src/limits.rs`.
- El desplazamiento no recoloca nada; se aplica en consultas y pintura.

## Como probarlo
`cargo test -p rsm-layout` (`tests/chrome.rs` compara con resultados de Chrome en `tests/cases`).
Lo cubre el humo a traves de `rsm-engine --test lifecycle`.

## Archivos clave
`src/tree.rs`, `src/engine.rs`, `src/block.rs`, `src/inline.rs`, `src/lines.rs`, `src/flex.rs`,
`src/grid.rs`, `src/table.rs`, `src/paint.rs`, `src/query.rs`.
