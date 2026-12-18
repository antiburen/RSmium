# rsm-js-syntax

Frente del motor JavaScript: analizador lexico bajo demanda sobre UTF-16, arbol sintactico, analizador
con errores tempranos (scripts, modulos y funciones diferidas) y expresiones regulares (analisis del
patron y motor de busqueda). Salio de `rsm-js` (docs/DIVISION-DE-CRATES.md); los integradores siguen
usando `rsm-js`.

## Dependencias permitidas
`rsm-js-base`.

## Interfaz publica
Ninguna para integradores: todo es interno de rsm-js (`#[doc(hidden)]`), para el compilador y la VM.

## Invariantes de seguridad
- Todo fuente es hostil: anidamiento acotado (el que fija la VM), sin recursion sin limite y nunca un
  panico por entrada de la pagina; los errores son `SyntaxError` con linea y columna.
- Las expresiones regulares tienen presupuesto de pasos: un patron que lo agota falla, no cuelga.

## Como probarlo
`cargo test -p rsm-js-syntax` (`src/parser_tests.rs`). Las pruebas de integracion y test262 siguen en
`rsm-js`.

## Archivos clave
`src/parser.rs`, `src/lexer.rs`, `src/ast.rs`, `src/regexp.rs`.
