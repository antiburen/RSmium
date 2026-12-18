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
  variantes con inmediato, comparacion y salto fundidos, `x + (y << k)` y suma + carga (`i32.load`,
  `i32.load8_u`) fundidos, saltos ya resueltos). Llamadas sin recursion de
  Rust; memoria lineal con comprobacion de limites en cada acceso; trampas exactas; NaN segun la
  especificacion; excepciones entre WebAssembly y el anfitrion; relaxed SIMD con la semantica determinista
  de la version no relajada.
- GC (`gc.rs`): estructuras, arrays (con datos del tamano de su elemento), `i31`, casts de todas las
  jerarquias, `array.new_data/elem`, `array.copy/fill/init_*`, conversiones `any`/`extern` y expresiones
  constantes de GC. Monton propio del almacen con recolector de marcado y barrido (lista de trabajo, sin
  recursion): raices en la pila de valores viva (conservadora), globales, tablas, segmentos, excepciones y
  raices del anfitrion (`Store::gc_root`/`gc_unroot`); campos recorridos con precision por su tipo. Tope de
  1 GiB por almacen (`out of memory` antes de reservar). Referencias codificadas en la ranura: `i31` y objeto
  con marca en los bits altos, valor del anfitrion sin marca (las conversiones `any`/`extern` son la identidad).
- Interrupcion como el JS: cada vuelta de bucle gasta lo que mide su cuerpo y cada llamada lo que mide la
  funcion; cada 4 M de instrucciones se consulta al anfitrion (`Host::check_interrupt`).
- Limites de ejecucion: 50 000 marcos, 64 MiB de pila de valores, 256 activaciones anidadas
  anfitrion-WebAssembly; marcos de hasta 65 535 ranuras (una funcion mayor no compila).
- Suite oficial (`WebAssembly/spec`, commit de `pruebas/suites.txt`) con lector propio de `.wast`/WAT:
  `test/core` 64 161 de 64 161 asertos (GC incluido) y `test/legacy` 164 de 164.
- Rendimiento (minimo de 5 ejecuciones; `--features perfil` cuenta las instrucciones internas ejecutadas):
  - inflate de 1 MiB x20 compilado de Rust (`examples/bench.rs`): 492 M instrucciones (751 M antes de las
    fusiones), 1,66 s frente a 133 ms en Chrome (unas 12 veces);
  - decodificador Draco 1.5.7 de Emscripten (`bunny.drc`): 40,4 M instrucciones por decodificacion (47,1 M
    antes), unos 75 ms frente a 10 ms en Chrome (unas 7,5 veces); compilar el modulo de 286 KB, 10 ms
    (Chrome, 4-5 ms).

## Pendiente
- API JS de WebAssembly (fase 3, crate `rsm-wasm-js`) y CSP `wasm-unsafe-eval`.
- GC: ciclos entre objetos de JS y de WebAssembly (integracion con el recolector de JS, fase 3). Las
  operaciones de GC pasan por el camino lento del interprete (fuera del bucle caliente).
- Hilos (`shared` y atomicos, prefijo 0xfe): se rechazan los atomicos como opcode ilegal.
- Los `exnref` y las excepciones creadas viven hasta que se libera el almacen (sin recoleccion propia).
- `module quote` con texto mal formado (pruebas del formato de texto) no se cuenta: no es parte del navegador.
