# rsm-strings

Textos de la interfaz del navegador, en espanol y en ingles: constantes y funciones que solo usan tipos
primitivos.
Salio de `rsmium` (`src/strings.rs`, docs/DIVISION-DE-CRATES.md) para que el renderer, el broker y la
aplicacion los compartan sin depender unos de otros. Los textos que necesitan tipos del broker (red,
procesos, pestanas) siguen en `rsmium::strings`, que reexporta todo esto.

## Dependencias permitidas
Ninguna.

## Interfaz publica
Constantes de texto (`&Text`, con las dos versiones; se usan como `&str` del idioma actual) y funciones
que los componen (`err_dns`, `bytes`, `dl_progress`...). El idioma es global al proceso: `set_lang`, `lang`,
`Lang::from_ui_languages` (como Chrome: espanol si Windows lo esta; si no, ingles) y `ENV_LANG`, con el
que el navegador se lo pasa a sus procesos hijos (`set_lang_from_env`). `ALL` lista todas las constantes.

Al anadir un texto: las dos versiones, el ingles con la redaccion de Chrome cuando exista.

## Invariantes de seguridad
- Sin dependencias: lo puede usar el renderer aislado sin enlazar nada del broker.
- Los textos que incluyen datos de la pagina (hosts, origenes) los reciben ya como texto; quien los
  muestra decide como escaparlos.

## Como probarlo
`cargo test -p rsm-strings` (comprueban que ningun texto falta ni se queda sin traducir en ningun idioma);
lo usan las pruebas de `rsmium`.

## Archivos clave
`src/lib.rs`, `src/tests.rs`.
