# rsm-anim

Transiciones y animaciones CSS del motor, y las de `Element.animate()` que le pasa `rsm-webapi`
(`ScriptAnimation`): estado por elemento, interpolacion de valores y lo que hay que aplicar en cada
instante. Salio de `rsm-engine` (`src/anim.rs`, docs/DIVISION-DE-CRATES.md); el motor lo usa como
`crate::anim` y reexporta su limite en `rsm_engine::limits`.

## Dependencias permitidas
`rsm-css`, `rsm-dom`, `rsm-webapi-host` (en pruebas, `rsm-html`). Prohibido llegar, ni indirectamente, a
JavaScript, a la API web ni a la red (`prohibido rsm-anim` en `pruebas/capas.txt`).

## Interfaz publica
`limits` (`MAX_ANIMATIONS`, reexportado por `rsm_engine::limits`). `anim` es interno del motor.

## Invariantes de seguridad
- Hojas y scripts hostiles: como mucho `MAX_ANIMATIONS` (2 000) animaciones y transiciones en curso.

## Como probarlo
`cargo test -p rsm-anim`; por `rsm-engine` y la suite `wpt-engine` (`web-animations`).

## Archivos clave
`src/anim.rs`, `src/limits.rs`.
