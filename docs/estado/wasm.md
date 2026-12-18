# WebAssembly (`rsm-wasm`)

## Hecho
- Decodificador binario y validador completos: WebAssembly 2.0 (MVP, multi-value, bulk memory, reference
  types, sign-ext, non-trapping float-to-int, SIMD de 128 bits, mutable globals) y lo estable en Chrome:
  excepciones (`try_table`/`exnref` y las heredadas `try`/`catch`/`delegate`/`rethrow`, sin mezclarlas),
  llamadas de cola, extended-const, multi-memory, memory64 (tambien tablas de 64 bits), relaxed SIMD,
  referencias tipadas y tipos de GC (grupos recursivos, subtipos, igualdad iso-recursiva).
- Limites de la API JS de WebAssembly (`src/limits.rs`) mas profundidad de bloques (100 000) y altura de
  la pila de operandos (1 000 000) propias.
- Suite oficial (`WebAssembly/spec`, commit de `pruebas/suites.txt`) con lector propio de `.wast`/WAT:
  todos los asertos de decodificacion y validacion de `test/core` (5 744) y `test/legacy` (86).

## Pendiente
- Interprete (fase 2): sin el, ningun `assert_return`/`assert_trap` se ejecuta (se cuentan como omitidos).
- API JS de WebAssembly (fase 3) y CSP `wasm-unsafe-eval`.
- Hilos (`shared` y atomicos, prefijo 0xfe): se rechazan los atomicos como opcode ilegal.
- `module quote` (pruebas del formato de texto) no se ejecuta: el formato de texto no forma parte del navegador.
