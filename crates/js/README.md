# rsm-js

Motor JavaScript: lexer, parser, compilador a bytecode, maquina virtual, recolector de basura, builtins,
RegExp, `Intl` y modulos ES. No conoce el DOM: el integrador expone sus objetos con funciones y clases
del anfitrion. La base (valor, cadenas, numeros, BigInt, Unicode) esta en `rsm-js-base`, el frente (lexer, AST,
parser, RegExp) en `rsm-js-syntax` y el compilador a bytecode en `rsm-js-compiler`; este crate
reexporta `Value`.

## Dependencias permitidas
`rsm-js-base`, `rsm-js-syntax`, `rsm-js-compiler`, `rsm-shmem` (`SharedArrayBuffer`).

## Interfaz publica
- `Runtime` con `Limits`: `eval`, modulos (`compile_module`, `link_module`, `evaluate_module`), realms,
  microtareas, presupuesto de tiempo e `InterruptHandle`.
- `Value`, `Rooted`, `ClassBuilder`, `CallInfo`, `JsError`, `DynamicImport`, `ModuleId`.
- Memoria de WebAssembly: `wasm_memory_buffer`, `with_wasm_buffer_lent`, `with_wasm_loans` y `lend_more` (prestan y devuelven siempre),
  `wasm_buffer_detach`, `is_wasm_memory_buffer`; `poll_interrupt` para el codigo del anfitrion que corre mucho.
- `SharedArrayBuffer`: `expose_shared_array_buffer` (solo con `crossOriginIsolated`), `set_can_block`/`can_block`
  (`Atomics.wait`), `set_shared_budget`, `shared_array_buffer` y `shared_memory_of` (la misma memoria en otro hilo).
- Bytes de un `BufferSource`: `buffer_bytes`/`buffer_bytes_mut` no dan los de un `SharedArrayBuffer`. Cada API
  web decide segun su Web IDL: sin `[AllowShared]`, `TypeError` (`is_shared_source`); con el,
  `allow_shared_bytes` (copia), `allow_shared_len` y `allow_shared_write`.

## Invariantes de seguridad
- Todo script es hostil: limites de memoria, pila, anidamiento y realms; RegExp con presupuesto de
  pasos; interrupcion por tiempo o desde otro hilo. Nunca un panico por entrada de la pagina.
- Sin JIT ni codigo generado en ejecucion (el renderer lo prohibe).
- El GC solo libera lo que no alcanza ninguna raiz; lo que guarda el anfitrion va en `Rooted`.
- Un ArrayBuffer de memoria de WebAssembly no lo separa JS (transferencia); mientras sus bytes estan
  prestados a WebAssembly se ve separado (longitud 0) por todos los caminos, y no cuenta en el montón de JS.
- Un `SharedArrayBuffer` no se separa ni crece; sus bytes viven en `rsm-shmem` (nunca en el `Vec` del buffer, asi
  que los caminos rapidos de los arrays tipados no lo ven) y se cobran al presupuesto que de el anfitrion. Sus
  bytes adelantan la recoleccion como los de un ArrayBuffer, y antes del `RangeError` por presupuesto se recoge.
  `Atomics.wait` se interrumpe con `InterruptHandle` y el presupuesto de tiempo.

## Como probarlo
`cargo test -p rsm-js` (`tests/hostile.rs` tarda unos 30 s). test262: `cargo x suites --solo test262`
con `RSM_TEST262_DIR` (minimos en `pruebas/minimos.txt`). Humo: `-p rsm-js --test lang`.

## Archivos clave
`src/interp.rs`, `src/fast.rs`,
`src/heap.rs`, `src/runtime.rs`, `src/api.rs`, `src/builtins/`, `src/intl/`,
`src/modules.rs`. Ejecutor de test262: `examples/test262.rs`.
