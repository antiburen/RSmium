# rsm-js

Motor JavaScript: lexer, parser, compilador a bytecode, maquina virtual, recolector de basura, builtins,
RegExp, `Intl` y modulos ES. No conoce el DOM: el integrador expone sus objetos con funciones y clases
del anfitrion. La base (valor, cadenas, numeros, BigInt, Unicode) esta en `rsm-js-base`, el frente (lexer, AST,
parser, RegExp) en `rsm-js-syntax` y el compilador a bytecode en `rsm-js-compiler`; este crate
reexporta `Value`.

## Dependencias permitidas
`rsm-js-base`, `rsm-js-syntax`, `rsm-js-compiler`.

## Interfaz publica
- `Runtime` con `Limits`: `eval`, modulos (`compile_module`, `link_module`, `evaluate_module`), realms,
  microtareas, presupuesto de tiempo e `InterruptHandle`.
- `Value`, `Rooted`, `ClassBuilder`, `CallInfo`, `JsError`, `DynamicImport`, `ModuleId`.

## Invariantes de seguridad
- Todo script es hostil: limites de memoria, pila, anidamiento y realms; RegExp con presupuesto de
  pasos; interrupcion por tiempo o desde otro hilo. Nunca un panico por entrada de la pagina.
- Sin JIT ni codigo generado en ejecucion (el renderer lo prohibe).
- El GC solo libera lo que no alcanza ninguna raiz; lo que guarda el anfitrion va en `Rooted`.

## Como probarlo
`cargo test -p rsm-js` (`tests/hostile.rs` tarda unos 30 s). test262: `cargo x suites --solo test262`
con `RSM_TEST262_DIR` (minimos en `pruebas/minimos.txt`). Humo: `-p rsm-js --test lang`.

## Archivos clave
`src/interp.rs`, `src/fast.rs`,
`src/heap.rs`, `src/runtime.rs`, `src/api.rs`, `src/builtins/`, `src/intl/`,
`src/modules.rs`. Ejecutor de test262: `examples/test262.rs`.
