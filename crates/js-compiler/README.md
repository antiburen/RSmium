# rsm-js-compiler

Compilador del motor JavaScript: recorre el arbol de `rsm-js-syntax` y produce bytecode por funcion,
con ambitos y variables capturadas ya resueltos, constantes, tablas de excepciones y posiciones para
los errores. Incluye la compilacion diferida de funciones y la de `eval`. Salio de `rsm-js`
(docs/DIVISION-DE-CRATES.md); los integradores siguen usando `rsm-js`.

## Dependencias permitidas
`rsm-js-base`, `rsm-js-syntax`.

## Interfaz publica
Ninguna para integradores: el formato del bytecode (`bytecode`) y el compilador (`compiler`) son
internos de rsm-js (`#[doc(hidden)]`), para la VM.

## Invariantes de seguridad
- El bytecode que sale de aqui es la unica entrada del interprete: los indices de constantes, saltos y
  variables que emite deben estar siempre dentro de rango.
- Nunca un panico por un programa valido para el analizador, por grande o anidado que sea.

## Como probarlo
No tiene pruebas propias: lo prueban `cargo test -p rsm-js` y test262 (`cargo x suites --solo test262`).

## Archivos clave
`src/compiler.rs`, `src/compile_expr.rs`, `src/compile_stmt.rs`, `src/bytecode.rs`.
