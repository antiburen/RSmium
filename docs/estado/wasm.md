# WebAssembly (`rsm-wasm`)

## Hecho
- Decodificador binario y validador completos: WebAssembly 2.0 (MVP, multi-value, bulk memory, reference
  types, sign-ext, non-trapping float-to-int, SIMD de 128 bits, mutable globals) y lo estable en Chrome:
  excepciones (`try_table`/`exnref` y las heredadas `try`/`catch`/`delegate`/`rethrow`, sin mezclarlas),
  llamadas de cola, extended-const, multi-memory, memory64 (tambien tablas de 64 bits), relaxed SIMD,
  referencias tipadas y tipos de GC (grupos recursivos, subtipos, igualdad iso-recursiva).
- Limites de la API JS de WebAssembly (`src/limits.rs`) mas profundidad de bloques (100 000) y altura de
  la pila de operandos (1 000 000) propias.
- Interprete sin JIT (`compile.rs`, `exec.rs`): traduccion en una pasada a codigo de registros (operandos
  por ranura del marco, `local.get` y constantes sin copias, destino redirigido al `local.set` siguiente,
  variantes con inmediato, comparacion y salto fundidos, saltos ya resueltos). Llamadas sin recursion de
  Rust; memoria lineal con comprobacion de limites en cada acceso; trampas exactas; NaN segun la
  especificacion; excepciones entre WebAssembly y el anfitrion; relaxed SIMD con la semantica determinista
  de la version no relajada.
- Interrupcion como el JS: cada vuelta de bucle gasta lo que mide su cuerpo y cada llamada lo que mide la
  funcion; cada 4 M de instrucciones se consulta al anfitrion (`Host::check_interrupt`).
- Limites de ejecucion: 50 000 marcos, 64 MiB de pila de valores, 256 activaciones anidadas
  anfitrion-WebAssembly; marcos de hasta 65 535 ranuras (una funcion mayor no compila).
- Suite oficial (`WebAssembly/spec`, commit de `pruebas/suites.txt`) con lector propio de `.wast`/WAT:
  `test/core` 63 520 de 64 161 asertos (todo salvo GC) y `test/legacy` 164 de 164.
- Rendimiento (inflate de 1 MiB x20 compilado de Rust, `examples/bench.rs`): unas 20-35 veces mas lento que
  Chrome con su compilador; la traduccion de un modulo de 247 KB tarda unos 4 ms.

## Pendiente
- API JS de WebAssembly (fase 3, crate `rsm-wasm-js`) y CSP `wasm-unsafe-eval`.
- Ejecucion de GC (`struct`, `array`, `i31`, conversiones `any`/`extern`, casts de la jerarquia `any`): el
  modulo valida pero no compila ("GC instructions are not supported yet").
- Hilos (`shared` y atomicos, prefijo 0xfe): se rechazan los atomicos como opcode ilegal.
- Los `exnref` y las excepciones creadas viven hasta que se libera el almacen (sin recoleccion propia).
- `module quote` con texto mal formado (pruebas del formato de texto) no se cuenta: no es parte del navegador.
