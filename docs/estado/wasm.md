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
- SIMD contra la traduccion de antes (`src/simd_fuzz.rs`, prueba dentro del crate): 600 modulos al azar con
  semilla fija (todas las operaciones v128 y las de relaxed SIMD, constantes de borde de f32 y f64, v128
  como resultado de `block`, `if` y `loop`, como argumento de llamada y en `select`, cargas y almacenes de
  carril, memoria de 64 bits y segunda memoria, direcciones fuera de rango) comparan resultado, trampa y
  memoria con la traduccion que copia los operandos y lo pasa todo por `simd::exec`. Lo que comparten las
  dos traducciones (las funciones de carriles) lo fijan resultados conocidos (`simd_known_results`:
  redondeo de `q15mulr`, `any_true`, `swizzle` con el indice 15) y la suite de la especificacion.
- Fusiones del traductor contra la misma funcion sin fusiones: `tests/fusions.rs` genera 500 modulos al azar
  con semilla fija (bloques con salidas tempranas, bucles con contador, cargas con direcciones compuestas,
  valor absoluto, copia y suma, indices leidos de tablas) y compara resultado, trampa y memoria con la
  misma funcion con un `block end` vacio entre cada dos instrucciones (cada fin de bloque es una etiqueta y
  corta las fusiones que miran atras). Otros 500 con coma flotante (`f32` y `f64`: productos con sumas y
  restas a uno u otro lado, acumuladores en locales, infinitos, NaN, cero negativo) y copias de memoria de
  4 y 8 bytes; de un NaN se compara que lo sea, no su carga util, que la especificacion deja libre. Las
  comprobaciones de etiqueta y de ranura de las fusiones (mutantes) las detecta esta prueba sola; que los
  productos fundidos redondean cada paso (no son `fma`) lo fija una prueba aparte con valores en los que
  `fma` daria otro resultado.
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
  - Distancia a Chrome por carga (2026-12-21, los dos navegadores uno detras de otro con la maquina igual de
    cargada, al 90-100 % por otros procesos: las cifras absolutas estan infladas, las proporciones valen;
    tiempo de reloj medido por la pagina):

    | Carga | RSmium | Chrome | Veces |
    |---|---|---|---|
    | Squoosh MozJPEG, captura de 1,6 MB (706x1442) | 2,2 s | 0,39 s | ~6 |
    | Squoosh OxiPNG nivel 2, la misma | 31,7 s | 2,26 s | ~14 |
    | Squoosh WebP, la misma | 11,0-22,4 s | 0,23-0,25 s | 45-100 |
    | Squoosh AVIF, la misma | no acaba en 120 s | 1,8-3,1 s | > 40 |
    | Squoosh redimensionado lanczos3 de la foto de 2,8 MB | 6,3-9,5 s | 2,6-7,4 s | 1,3-2,4 |
    | Rapier 3D 0.14 (fisica, modulo de 1,44 MB), 1000 cajas, 200 pasos | 13,0 s | 1,10 s | ~12 |
    | Rapier: compilar, instanciar y crear el mundo | 399 ms | 252 ms | 1,6 |
    | Draco 1.5.7, 10 decodificaciones de `bunny.drc` | 1,01 s | 81 ms | ~12,5 |
    | Draco: compilar el modulo de 286 KB | 43 ms | 3,5 ms | ~12 |
    | MozJPEG de la foto de 2,8 MB, banco fuera del navegador (CPU) | 14,6 s | 0,94 s (limpio) | ~15 con carga; ~12 limpio |

    El codigo escalar (MozJPEG, OxiPNG, Rapier, Draco, inflate) queda a 6-15 veces de Chrome con su JIT. WebP y AVIF se
    salen: Squoosh carga sus versiones SIMD si el navegador valida SIMD, y aqui cada operacion v128 sale del
    despacho a `simd::exec` (una `match` de unas 250 operaciones), con los operandos copiados a temporales y el
    v128 armado byte a byte. Medido aparte: unos 19 ns por operacion v128 frente a unos 2 ns por operacion
    escalar, asi que ocho carriles de i16 cuestan como cuatro i32 escalares en lugar de uno. El redimensionado
    sale cerca porque el de Chrome tambien es WebAssembly (Rust) y le toca compilarlo.

    Juicio: en el camino escalar el interprete esta cerca de su limite. Las ultimas rondas de fusiones dieron
    un 7 % de instrucciones y un 12-16 % de tiempo, y el perfil de MozJPEG es plano (ninguna instruccion pasa
    del 10 %); lo que queda son fusiones de un punto o dos cada una y la representacion de los marcos. Lo que
    no esta agotado es SIMD: llevar las operaciones v128 frecuentes (cargas y almacenes con direccion, sumas,
    restas, productos y desplazamientos por carril, `shuffle`, `splat`, `extract_lane`, comparaciones,
    `bitselect`) al despacho principal, con ranuras directas y el valor como `u128` o carriles nativos, deberia
    acercar WebP y AVIF a la distancia del resto (estimacion por el banco aparte, sin medir aun). Despues de eso, bajar de
    ~10 veces en codigo escalar pide generar codigo (regla 11).
  - SIMD con ranuras directas (2026-12-21): cada operacion v128 lee sus operandos donde esten (una local sin
    copiarla) y escribe en su destino, que un `local.set` puede redirigir a la local (`Ins::V`); `v128.load`
    y `v128.store` de la memoria 0 de 32 bits van por el despacho principal (`V128Load`, `V128Store`). Las
    operaciones frecuentes (aritmetica, comparaciones, desplazamientos, extensiones y estrechamientos por
    carril, `shuffle`, `swizzle`, `splat`, `extract_lane`, `replace_lane`, `bitselect`, constantes) se hacen
    en el mismo despacho con el v128 como `u128` y los carriles como arrays: llamar a una funcion aparte
    costaba mas que la operacion (unos 25 ns frente a 4-6 ns en el banco aparte). Las raras siguen en
    `simd::exec`. En WebP de Squoosh (banco fuera del navegador, captura de 1,6 MB, tiempo de CPU) se pasa de
    11,5 s a 5,2 s (2,2 veces), con el mismo resultado byte a byte; las instrucciones internas bajan de 476 M
    a 333 M a media resolucion (las copias de v128 eran el 28 %). En el navegador, con la maquina al 100 %:
    11,4 s frente a 1,2 s en Chrome (unas 10 veces; antes 45-100). Lo que queda en WebP es sobre todo codigo
    escalar y `shuffle` (el 22 % de las operaciones v128; sin `pshufb` en Rust seguro). El traductor
    reconoce las formas frecuentes de `shuffle` (intercalar carriles bajos o altos de 1, 2, 4 u 8 bytes,
    carriles pares o impares, `alignr`, giro de un solo v128, un carril repetido; en WebP son casi el 90 %
    de los `shuffle` ejecutados) y las hace con desplazamientos y carriles en vez de byte a byte: WebP
    pasa de 5,2 s a 4,6 s de CPU (-10 %), mismo resultado; MozJPEG igual. Las constantes v128 dentro de
    bucles no se sacaron fuera: son el 2 % de las instrucciones de WebP y de las mas baratas.
  - Distancia a Chrome con SIMD en el despacho principal y los patrones de `shuffle` (2026-12-21, segunda
    medida; maquina al 60-100 % por otras compilaciones, cada carga en los dos navegadores una detras de otra:
    valen las proporciones):

    | Carga | RSmium | Chrome | Veces | Antes |
    |---|---|---|---|---|
    | Squoosh MozJPEG, captura de 1,6 MB | 3,8 s | 0,41 s | ~9 | ~6 |
    | Squoosh WebP (SIMD), la misma, dos calidades | 8,8 y 7,4 s | 0,47 y 0,26 s | 19-28 | 45-100 (10 con la maquina al 100 %) |
    | Squoosh AVIF, la misma | 54,7 s (la primera; la segunda la cortaba el tope de 60 s por tarea de worker, ya quitado) | 4,4 y 7,7 s | ~7-12 | no acababa en 120 s |
    | Squoosh OxiPNG niveles 2 y 3 | 18,7 y 59,5 s | 5,5 y 3,9 s | 3,4-15 | ~14 |
    | Rapier 3D, 1000 cajas, 200 pasos | 12,9 s | 0,89-1,04 s | ~13 | ~12 |
    | Draco, 10 decodificaciones | 642 ms | 87 ms | ~7,4 | ~12,5 |
    | Draco: compilar el modulo de 286 KB | 25 ms | 2,4 ms | ~10 | ~12 |

    Lo que queda: el codigo escalar sigue a 7-13 veces (Rapier, MozJPEG, Draco), el limite del interprete sin generar
    codigo; WebP baja pero sigue lejos (sobre todo escalar y `shuffle` sin `pshufb`); AVIF y OxiPNG comparan un hilo
    contra los varios de Chrome, que en squoosh.app usa la version con hilos (`SharedArrayBuffer`, fase 2 del
    aislamiento). Un AVIF de mas de 60 s lo mataba el tope por tarea de los workers, que ya no existe (Chrome no lo pone).
  - Rapier, fusiones de coma flotante, de copias y de bucles enteros (2026-12-22). El perfil de los 200 pasos
    (en tareas sueltas para no chocar con el tope por tarea de la pagina) es casi todo coma flotante:
    productos seguidos de una suma o resta. El traductor funde `x * y +- z` y `z - x * y` (`f32` y `f64`) y
    `x * y +- z * w` (`f32`) en una instruccion que redondea cada paso como sin fundir, y una carga de 4 u 8
    bytes cuyo valor solo lee el almacenamiento siguiente en una copia de memoria a memoria (el `memcpy` por
    palabras de compiler-builtins y las copias de campos). Con eso, el 30 % de lo ejecutado resulto ser un
    `sqrtf` por software de `libm` (raiz bit a bit, unas 265 instrucciones internas por llamada; Chrome
    ejecuta el mismo codigo). No se reconoce la funcion: se funden las formas genericas de su bucle,
    `(a - b) << k` y una comparacion i32 con el `select` que lee su resultado (que sigue escribiendo la
    condicion si va a una local), y el bucle de relleno por palabras (`memset`: almacenamiento por el
    puntero, `p += 4` y comparacion en una instruccion). Instrucciones internas de los 200 pasos: 6,09 G a
    4,99 G (-18 %), mismo resultado. Tiempo, 5 pares alternados: minimo 8,6 a 6,2 s, mediana 8,7 a 6,8 s
    (-25 %; con la maquina menos cargada que en la tabla de arriba). Lo que queda: cargas `f32` con su
    direccion (`base + k` en una local y la carga, 5,6 % de los pares), pares de cargas de la misma base
    (3,1 %) y el resto repartido en fusiones de un 2-3 % cada una.
  - Squoosh elige la version: WebP con SIMD si `WebAssembly.validate` acepta SIMD (aqui si); AVIF y OxiPNG
    no tienen version SIMD, sino una con hilos que Chrome usa en squoosh.app (aislamiento de origen cruzado,
    `SharedArrayBuffer`). Estas medidas son de antes de los hilos: AVIF (> 40 veces) y OxiPNG (~14)
    comparan un hilo contra varios. Ya hay memoria compartida y atomicos (abajo); falta medir esas versiones.
    El bucle de despacho se instancia una vez por clase de memoria 0 (propia o compartida), con las mismas
    instrucciones rapidas y fusionadas en las dos: en rsm-codec compilado a WebAssembly (inflate y CRC32) la
    memoria compartida cuesta 1,13 veces la propia (2,5 cuando iba por `MemOp`); la propia no cambia (0,99).

- Hilos (propuesta *threads*): memorias `shared` (en `rsm-shmem`: trozos de 64 KiB que se reservan al crecer;
  la memoria, su tabla de trozos y los trozos se cobran al presupuesto del proceso, tambien las memorias
  vacias, mientras viva algun almacen o buffer que la vea; `memory.grow` de varios hilos se suma sin
  perderse), todos los
  atomicos del prefijo 0xfe (cargas, almacenamientos, `rmw`, `cmpxchg`, `wait`/`notify` y `atomic.fence`, con
  alineacion natural obligada) y `memory.atomic.wait` interrumpible (la terminacion de un worker lo corta;
  en el hilo principal de una pagina, trampa como en Chrome). Suite `wasm-threads` (`test/core/threads`
  del repositorio de la propuesta, con hilos de verdad en el ejecutor de `.wast`): 456/456. En el navegador,
  la memoria compartida solo con `crossOriginIsolated`: si no, un modulo que la define o importa no compila
  (`validate` da `false`) y `Memory({shared: true})` (que exige `maximum`) da una memoria normal. Aqui es mas estricto que Chrome,
  que sin aislamiento oculta el global `SharedArrayBuffer` pero compila esos modulos y da un
  `SharedArrayBuffer` como `buffer`. Las atomicas sobre una memoria propia no necesitan aislamiento.
- Clonado y mensajes (el grupo de agentes aqui es la ventana y sus workers dedicados): un `Module` sin
  memoria compartida va a `structuredClone`, a la propia ventana y a los workers este o no aislada; una
  `Memory` compartida, un `SharedArrayBuffer` y un `Module` que usa memoria compartida, solo aislada.
- Un worker `data:` nunca esta aislado (HTML, "run a worker"): sin `SharedArrayBuffer`, y lo compartido que
  le llega da `messageerror`. Chrome 159 y la norma se lo entregan (al recibir solo exigen el mismo grupo
  de agentes); aqui somos mas estrictos.
- Vistas sobre un `SharedArrayBuffer` en las API, segun su Web IDL. Con `[AllowShared]` se copian o escriben
  sus bytes: `TextDecoder`, `TextDecoderStream`, `TextEncoder.encodeInto`, todo WebGL y las claves de
  IndexedDB. Sin el, `TypeError`: `Blob`/`File`, cuerpos de `fetch`/`Request`/`Response`/XHR,
  `WebSocket.send`, `sendBeacon`, `crypto.getRandomValues`, WebCrypto, `ImageData`,
  `SourceBuffer.appendBuffer`, las vistas de WebAudio (`copyToChannel`, `copyFromChannel`, el analizador,
  `getFrequencyResponse`, `WaveShaperNode.curve`) y `WebAssembly.validate`/`Module`/`compile`/`instantiate`. Chrome 159 se aparta
  del Web IDL en esto: rechaza la memoria compartida en `TextDecoder` y `encodeInto`, y la admite en los
  cuerpos de `Request`/`Response` y en las vistas que compila WebAssembly. No hay WebCodecs.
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
- Marcos del mismo origen: por la norma comparten grupo de agentes y podrian pasarse un `Module` o un
  `SharedArrayBuffer`; aqui cada documento tiene su runtime y los mensajes entre ellos van en bytes por el
  navegador, asi que quien envia recibe `DataCloneError`. Entre origenes distintos nunca se comparte memoria
  (con `crossOriginIsolated` el grupo de agentes es por origen), pero la norma entrega `messageerror` a quien
  recibe en vez de fallar al enviar. Un `Module` a una ventana de otro origen del mismo sitio sin aislar
  tampoco viaja.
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
- Los `exnref` y las excepciones creadas viven hasta que se libera el almacen (sin recoleccion propia).
- `module quote` con texto mal formado (pruebas del formato de texto) no se cuenta: no es parte del navegador.
