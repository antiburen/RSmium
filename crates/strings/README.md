# rsm-strings

Textos de la interfaz del navegador (espanol): constantes y funciones que solo usan tipos primitivos.
Salio de `rsmium` (`src/strings.rs`, docs/DIVISION-DE-CRATES.md) para que el renderer, el broker y la
aplicacion los compartan sin depender unos de otros. Los textos que necesitan tipos del broker (red,
procesos, pestanas) siguen en `rsmium::strings`, que reexporta todo esto.

## Dependencias permitidas
Ninguna.

## Interfaz publica
Constantes de texto y funciones que los componen (`err_dns`, `bytes`, `dl_progress`...).

## Invariantes de seguridad
- Sin dependencias: lo puede usar el renderer aislado sin enlazar nada del broker.
- Los textos que incluyen datos de la pagina (hosts, origenes) los reciben ya como texto; quien los
  muestra decide como escaparlos.

## Como probarlo
`cargo test -p rsm-strings`; lo usan las pruebas de `rsmium`.

## Archivos clave
`src/lib.rs`.
