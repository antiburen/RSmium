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
  `i32.load8_s/u`, `i32.load16_s/u`) fundidos, saltos ya resueltos; los saltos de vuelta a un bucle cobran
  su presupuesto; `i32.add` con inmediato + salto, `i32.add` + comparacion y salto, dos comparaciones al
  mismo destino y `(x << k) + C` como direccion van en una instruccion; constantes como inmediato tambien a
  la izquierda, en la resta al reves, la division y el resto, `select` y los almacenes; `select` de tres
  operandos escrito en la local; las copias de una local leida antes de un `local.tee` que la cambia van
  delante del calculo). Llamadas sin recursion de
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
  - decodificador Draco 1.5.7 de Emscripten (`bunny.drc`): 37,1 M instrucciones por decodificacion (47,1 M
    antes), unos 75 ms frente a 10 ms en Chrome (unas 7,5 veces); compilar el modulo de 286 KB, 10 ms
    (Chrome, 4-5 ms);
  - Squoosh, MozJPEG (worker, embind): la imagen de 13 KB, 188 M instrucciones (250 M antes de las fusiones
    de saltos, cargas y comparaciones y de las mejoras del traductor), unos 0,5 s frente a 150 ms en Chrome. La
    foto de 2,8 MB (3872x2592) en un banco fuera del navegador, en tiempo de CPU: 18,1-18,8 s antes, 11,9 s
    despues del despacho mas ligero (la instruccion se lee por referencia y cada brazo decodifica solo sus
    campos; el pc se enmascara sobre un codigo de longitud potencia de dos, sin comprobar limites; las
    comparaciones de los saltos fundidos sin salto indirecto; la memoria 0 como porcion en registros) y de
    fusiones nuevas (carga de 16 bits con el indice leido de una tabla, contador de bucle con su
    comparacion, dos sumas encadenadas por un salto, `br_if` sobre una carga); 7,1 G instrucciones internas
    (6,5 G despues). Chrome, 0,94 s: unas 12-13 veces. Compilar el modulo de 252 KB, 9 ms. Despues, sin
    generar codigo maquina: el despacho sin comprobar el limite del codigo (el pc se enmascara con
    `len - 1`), las trampas como camino frio y las cargas sin pasar por un `Result` con los bytes; mas
    fusiones (tres sumandos, valor absoluto con su signo, base mas constante dentro de la carga con la suma
    en 32 bits, carga a una local con su `br_if`, `x & ~y`, desplazamiento de una constante, copia y
    post-incremento, carga f32 con suma); las operaciones poco frecuentes (redondeos, raices, conversiones
    raras) en una sola variante para dejar sitio. A media resolucion, 1,67 G instrucciones internas pasan a
    1,55 G (-7 %) y el tiempo de CPU baja un 12-16 % (minimo y mediana de 8, maquina cargada). Las ranuras de
    constantes se probaron y se quitaron: en MozJPEG casi todas las constantes son asignaciones reales.

- API JS (`rsm-webapi-wasm`, area de la API web, en ventanas y workers): `Module`, `Instance`, `Memory`,
  `Table`, `Global`, `Tag`, `Exception`, `JSTag`, `compile`, `instantiate`, `validate`, `compileStreaming` e
  `instantiateStreaming` (exigen `Content-Type: application/wasm`, respuesta CORS legible y estado correcto),
  `CompileError`, `LinkError` y `RuntimeError`. Conversiones de valores con BigInt para i64, `externref` y
  `anyref` (i31 como numero, objetos de GC opacos).
- Memoria: los bytes viven en su `ArrayBuffer` (marcado de WebAssembly, no transferible: `DataCloneError` en
  `postMessage` y `structuredClone` con transferencia) y se prestan al almacen mientras corre WebAssembly; las
  importaciones de JS ven la memoria entera (tambien si crecio antes o crece dentro, y las memorias de
  instancias creadas dentro). Tope por proceso renderer: min(4 GiB, 1/4 de la RAM) para memorias, tablas,
  monton de GC y modulos compilados, cobrado antes de reservar; 10 000 modulos y 10 000 instancias por realm.
- CSP: compilar e instanciar exigen `'wasm-unsafe-eval'` o `'unsafe-eval'` en `script-src` (o `default-src`).
  Los temporizadores con cadena miran tambien `script-src`, no `script-src-elem`.
- WPT `wasm/jsapi` por el motor (`crates/engine/tests/wpt.rs`, ventana y worker dedicado): 1 900 de 2 233
  subpruebas (84 %). Lo que falta, sobre todo: `function/` (type reflection), `js-string/` (builtins de cadenas),
  `jspi/`, `esm-integration/` (modulos ES de wasm), `memory/` (`toFixedLengthBuffer`/`toResizableBuffer`, memory64
  por la API JS) y algo de `exception/`.
- Trampas como `RuntimeError`; interrupciones y presupuesto de tiempo de JS cortan WebAssembly como a un script;
  las excepciones de JS cruzan WebAssembly y vuelven intactas.

## Pendiente
- `Module` por `postMessage`: de momento siempre `DataCloneError` (deberia poder dentro del agent cluster).
- Compilacion asincrona en otro hilo (ahora en una microtarea del hilo que la pide) y limite de 8 MB de la
  compilacion sincrona en el hilo principal.
- Realms distintos del mismo proceso (iframes del mismo sitio) tienen almacenes separados: un objeto de
  WebAssembly de uno no sirve en otro.
- Valores de JS guardados por WebAssembly (`externref`) y objetos de GC vistos por JS viven hasta que se suelta
  el realm: falta el marcado cooperativo con el recolector de JS (paso 4).
- GC: ciclos entre objetos de JS y de WebAssembly (integracion con el recolector de JS, fase 3). Las
  operaciones de GC pasan por el camino lento del interprete (fuera del bucle caliente).
- `Sec-Fetch-Dest` de `<link rel=preload as=audio|track>`: el destino `Media` del protocolo, rsm-net y rsm-host
  sale siempre como `video` (la CSP ya los juzga bien por `media-src`); faltan variantes `audio` y `track`.
- Hilos (`shared` y atomicos, prefijo 0xfe): se rechazan los atomicos como opcode ilegal.
- Los `exnref` y las excepciones creadas viven hasta que se libera el almacen (sin recoleccion propia).
- `module quote` con texto mal formado (pruebas del formato de texto) no se cuenta: no es parte del navegador.
