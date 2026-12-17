# rsm-css

Parser CSS, selectores de nivel 4, cascada con capas, valores computados, invalidacion, CSSOM basico y
hoja de estilo del agente de usuario.

## Dependencias permitidas
`rsm-dom`.

## Interfaz publica
- `StyleSheet::parse`, `StyleEngine` (`add_sheet`, `restyle`, `style`, avisos de cambios del DOM).
- `ComputedStyle` y sus grupos compartidos con `Rc`; `values`, `properties`, `selector`, `media`.

## Invariantes de seguridad
- Hojas y selectores son hostiles: limites en `src/limits.rs` (reglas, anidamiento, presupuesto de
  coincidencia en arboles profundos).

## Como probarlo
`cargo test -p rsm-css` (`tests/hostile.rs` es la mas lenta, unos 20 s). Lo cubre el humo a traves
de `rsm-engine --test lifecycle`.

## Archivos clave
`src/engine.rs`, `src/stylist.rs`, `src/selector.rs`, `src/matching.rs`, `src/stylesheet.rs`,
`src/shorthand.rs`, `src/values/`.
