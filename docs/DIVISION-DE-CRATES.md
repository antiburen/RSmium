# Propuesta: division de los crates grandes

Estado: propuesta; hecha la division de browser (rsm-strings, -mediaproc, -gpuproc, -renderer, -profile,
-host) y los cortes de css (rsm-css-syntax, rsm-selectors, rsm-css-values), de js
(rsm-js-base, rsm-js-syntax, rsm-js-compiler) y la primera ronda de webapi (rsm-webapi-host, -core,
-webgl, -idb, -media, -crypto). Cifras de diciembre de 2026 (lineas de `src/`, sin pruebas).

| Crate | Lineas | Problema |
|---|---|---|
| js | 39 300 | un cambio en un builtin recompila parser, compilador y VM; los archivos mas grandes del repositorio (`parser.rs`, `interp.rs`, `heap.rs`) |
| webapi | 37 400 (+ JS propio) | dos nudos (`cx.rs`, `obj.rs`) de los que depende todo y que dependen de todo |
| browser | 22 000 | interfaz, orquestacion, renderer y proceso de medios en un crate: la frontera del sandbox no se ve en el grafo |
| engine | 18 700 | recursos, formularios, SVG, lienzo y medios mezclados con el ciclo de vida de la pagina |
| css | 17 100 | ya tiene capas limpias; se puede cortar casi sin tocar codigo |

Por que partir: compilacion incremental (cargo recompila por crate, no por modulo), `cargo x probar afectado`
mas fino (un cambio en `Intl` no deberia probar el parser), agentes en paralelo sin pisarse (cada crate
tiene su ficha y su dueno durante una tarea) y fronteras de seguridad visibles en los `Cargo.toml`.

## Reglas para todos los cortes
1. **La API publica no cambia.** El crate original queda como fachada que reexporta (`pub use rsm_js_base::Value;`):
   ningun dependiente se toca en el mismo paso. Los dependientes se migran despues, si conviene, uno a uno.
2. **Mover sin reescribir.** Cada paso mueve archivos enteros (git ve el renombrado y las ramas en curso que
   tocan esos archivos se fusionan con deteccion de renombrados) y solo cambia rutas `crate::` y visibilidades.
   Nada de refactorizar en el mismo cambio.
3. **Un paso, un crate nuevo, una fusion.** El coordinador congela el crate afectado durante la fusion (ningun
   agente trabaja en el), lo parte, pasa `cargo x comprobar` y `cargo x probar completo`, y lo libera. Lo que
   estuviera a medio hacer se rebasa sobre el nuevo arbol.
4. Cada crate nuevo nace con su `README.md` (ficha), `[lints] workspace = true`, su entrada en la tabla de
   `docs/ARQUITECTURA.md` y su archivo en `docs/estado/` si tiene estado propio.
5. Visibilidad: lo que hoy es `pub(crate)` y cruza el corte pasa a `pub` con `#[doc(hidden)]` y un comentario
   "interno de rsm-js"; no se amplia la interfaz real.

## js (39 300 -> 5 crates)
Grafo interno medido (`crate::x` por archivo): las piezas basicas (`value`, `strings`, `numconv`, `bigint`,
`unicode`) no dependen de nada; el frente (`lexer`, `ast`, `parser`, `regexp`) solo de ellas; el compilador
(`bytecode`, `compiler`, `compile_*`) del frente; la VM (`heap`, `object`, `interp`, `fast`, `ops`, `runtime`,
`api`, `eval`, `modules`, `builtins`) de todo; `intl` solo de `numconv`, `unicode` y del registro de builtins.

| Crate nuevo | Contenido | Depende de | Lineas |
|---|---|---|---|
| `rsm-js-base` | `value`, `strings`, `numconv`, `bigint`, `unicode`, `unicode_data` (generado) | - | 5 400 |
| `rsm-js-syntax` | `lexer`, `ast`, `parser`, `regexp` (analisis y motor) | base | 5 700 |
| `rsm-js-compiler` | `bytecode`, `compiler`, `compile_expr`, `compile_stmt` | base, syntax | 4 200 |
| `rsm-intl` | algoritmos y datos de `intl/` (formato de numeros y fechas, plurales, colacion, segmentacion, locales) como funciones Rust puras | base | 4 900 |
| `rsm-js` (fachada y VM) | `heap`, `object`, `interp`, `fast`, `ops`, `runtime`, `api`, `eval`, `modules`, `builtins/`, y los enlaces de `Intl` a la VM | todos los anteriores | 19 200 |

Orden: base -> syntax -> compiler -> intl. `intl` necesita un paso previo dentro de `rsm-js`: separar en cada
archivo de `intl/` la parte pura (calculo) de la que registra objetos en el runtime (hoy `intl/mod.rs` y
`datetime.rs` usan `builtins`); la parte de registro se queda en la VM. `heap.rs` usa `intl` y `regexp` solo
para tipos de objetos internos: queda igual porque esos crates estan por debajo.

**Pendiente: `rsm-intl`.** Aplazado tras el corte de compiler: `rsm-js` quedo en 26 000 lineas (excepcion de
40 000) y separar calculo y registro en `intl/` ya no es solo mover archivos. Se retoma cuando `rsm-js` lo
necesite o haya que bajar su excepcion.

Siguiente nivel, cuando haga falta: `builtins/` en su propio crate exige una interfaz entre builtins y VM
(registro de funciones nativas por tabla), que hoy no existe; no se propone aun. `parser.rs` (3 082 lineas) y
`interp.rs` (2 324) se parten por modulos dentro de su crate (expresiones / sentencias / clases; bucle /
llamadas / excepciones) antes o despues del corte, en cambios separados.

## webapi (37 400 -> fachada + 9 crates)

**Plan en ejecucion (medido el 2026-12-19 con 44 900 lineas, 2 170 de ellas de JS propio).** La fase 0 de mas
abajo no sirve tal cual: ademas de `cx.rs` y `obj.rs`, `bind`, `events`, `eventloop` y `classes` dependen de
`forms`, `scripts`, `worker`, `window_api`, `document` y `shadow`, asi que una base por debajo de las areas se
llevaria casi todo el nucleo del DOM. Se hace al reves: el grueso queda como nucleo y suben por encima las
areas que el nucleo apenas nombra.

1. `rsm-webapi-host` (hoja, solo mover): `host.rs`, `canvas_api.rs`, `canvas_path.rs` y los tipos del backend
   de WebGL (`gl_backend.rs`: `GlPixels`, `WebGlBackend`, `RemoteGl`). Unas 1 950 lineas.
2. Fase 0 minima, sin cambiar comportamiento: las variantes de `ObjData` de webgl, media/mse y `CryptoKey` pasan
   a una generica con acceso comprobado (mismo error que hoy si el objeto no es del tipo esperado, nunca
   panico, ninguna via nueva entre areas ni entre realms); una tabla de ganchos del nucleo hacia esas areas,
   rellenada una vez al crear la ventana e inaccesible desde JS; los `register` de esas areas pasan a la
   fachada en el mismo orden; los tipos de estado `IdbState` y `media::Pending` se quedan en el nucleo.
3. Corte (hecho): `rsm-webapi-core` (34 300, excepcion de 36 000 hasta 2027-06-30), y por encima
   `rsm-webapi-webgl` (4 000), `rsm-webapi-idb` (1 950 con `idb.js`), `rsm-webapi-media` (1 770) y
   `rsm-webapi-crypto` (500); `rsm-webapi` queda como fachada (1 000: `Window`, el hilo de los workers y la
   tabla de enganches). La instalacion del global (`global.rs`) va al nucleo porque la usan los marcos en
   blanco; el hilo de un worker crea su `Window`, asi que va a la fachada y el nucleo lo arranca por el
   enganche `worker_main`.

**Pendientes de sus areas (ya existian; vistos en la revision de la fase 0, no son de la division):**
- WebGL: el estado de un objeto de extension (`GlExt`) guarda solo su contexto, no que extension es; los
  metodos de una extension aceptan como `this` el objeto de otra del mismo contexto.
- `transplant::movable` solo mira, de las areas, la `TextTrackList` (`TextTracksData`): no ve los nodos que
  citan `TrackData` (`<track>` y elemento de medios) ni `MsData` (elemento al que esta adjunto).
- `TextTrackList.length` no comprueba su `this`; el `MediaSource` y el `CryptoKey` de un marco en blanco valen
  en los metodos de la ventana (mismo `Cx`). Lo fija `crates/webapi/tests/areas.rs`.

**Segunda ronda (planificada, sin ejecutar):** con el mismo patron de ganchos, sacar de `rsm-webapi-core`
`net` + `websocket` + `eventsource.js` (unas 2 400), `canvas.rs` (hecho: el contexto 2D y sus interfaces en
`rsm-webapi-canvas`; las superficies, `ImageData`, `ImageBitmap` y su paso entre hilos, que usan `worker` y
webgl, siguen en el nucleo),
`forms` (2 511) y los workers (`worker`, `modules`, `scripts`, unas 3 600), hasta dejar el nucleo por debajo
de 25 000 y quitar su excepcion. Sacar el JS propio a un crate de datos bajaria la cifra sin desatar nada: no
se hace.

**Propuesta original (sustituida por lo anterior):**
`cx.rs` (contexto de la ventana) y `obj.rs` (enum de todos los tipos de objeto) dependen de casi todos los
modulos y casi todos dependen de ellos. Partir sin resolver eso solo traslada el ciclo. Por eso hay una fase 0
dentro del crate:

**Fase 0 (dentro de `rsm-webapi`, sin crates nuevos):**
- `obj.rs`: de un enum cerrado a un registro de clases por area (cada area declara sus tipos y su `trace` para
  el GC); `obj.rs` deja de nombrar a `canvas`, `net`, `media`...
- `cx.rs`: el estado de cada area (temporizadores, workers, IndexedDB, lienzos, sockets) pasa a una estructura
  propia del area, guardada en el contexto por tipo; `cx.rs` deja de conocerlas.
- `Host`: se parte en subrasgos por area (`HostRed`, `HostAlmacen`, `HostMarcos`, `HostMedios`...) con un rasgo
  `Host` que los agrupa, para que cada area pida solo lo suyo. Los integradores (`rsm-engine`, pruebas) no
  cambian: siguen implementando `Host`.

**Fase 1 (hojas sin enlaces a JS):**

| Crate nuevo | Contenido | Depende de |
|---|---|---|
| `rsm-csp` | `csp.rs` (sin `window_api`: recibe la politica ya analizada) | url |
| `rsm-clone` | formato del clonado estructurado (`message.rs`) | - |
| `rsm-canvas-model` | `canvas_api`, `canvas_path`, `canvas_style` (estado y trazados del lienzo, sin JS) | - |

**Fase 2 (enlaces por area, sobre una base comun):**

| Crate nuevo | Contenido | Depende de |
|---|---|---|
| `rsm-webapi-base` | `cx`, `obj` (registro), `bind`, `exc`, `classes` (registro), `events`, `eventloop`, `limits`, rasgos `Host` | js, dom |
| `rsm-webapi-dom` | `node`, `element`, `document`, `domcore`, `attrs`, `collections`, `insertion`, `markup`, `mutation`, `range`, `traversal`, `shadow`, `custom`, `state`, `geometry`, `observers` | base, html |
| `rsm-webapi-cssom` | `cssom` | base, dom, css |
| `rsm-webapi-forms` | `forms`, `elements`, `input`, `focus` | base, dom |
| `rsm-webapi-net` | `net` (fetch, XHR), `websocket`, `streams.js`, `eventsource.js` | base, url, csp |
| `rsm-webapi-workers` | `worker`, `modules`, `scripts` | base, clone, csp |
| `rsm-webapi-storage` | `idb`, `idb.js`, `data` (Storage, Blob) | base, idb, clone |
| `rsm-webapi-media` | `media`, `mse` | base, media |
| `rsm-webapi-canvas` | `canvas` (enlaces) | base, canvas-model |
| `rsm-webapi` (fachada) | `window`, `window_api`, `page`, `frames`, `blank`, `extras`, `matrix`, registro de todas las areas | todos |

Orden: fase 0 completa (varios cambios pequenos, cada uno con `probar completo` y la suite WPT de webapi sin
bajar de los minimos) -> fase 1 -> `rsm-webapi-base` -> areas de la mas aislada a la mas conectada:
storage, media, canvas, net, workers, cssom, forms, dom. `forms.rs` (2 500) y `canvas.rs` (2 320) se parten
por modulos antes de moverlos.

## browser (22 000 -> 5 crates)

**Plan en ejecucion (medido el 2026-12-19 con 26 200 lineas).** Pasos, una foto cada uno: 0) aristas
prohibidas transitivas en `cargo x comprobar` (`prohibido` en `pruebas/capas.txt`); 1) `rsm-strings`
(textos sin tipos del broker); 2) `rsm-mediaproc`; 3) `rsm-gpuproc` (`gpu/`, nuevo desde la propuesta);
4) `rsm-renderer` (con la parte de `identity` que lee el renderer y el envoltorio `Shm` en un crate que
ya usen ambos); 5) `rsm-profile`; 6) `rsm-host` (sobre `rsm-webapi` en vez de `rsm-engine`). Revision de
seguridad independiente tras el 4 y el 6. Hecho hasta el 6: rsmium queda en unas 9 100 lineas (app/, ui/,
testmode, `UaVariant`, `main_entry`); `rsm-host` lleva la excepcion de modulo `rsm-host/host` (antes
`rsmium/host`) hasta partir `host/mod.rs` y `frames`. Limite: sigue siendo un solo ejecutable, asi que el proceso
renderer carga todo el binario; la division asegura al compilar que su codigo no llama al del broker.

**Siguiente trabajo (apuntado, sin hacer):**
- Ejecutables separados por proceso (renderer, medios, GPU), para que el codigo del broker ni siquiera
  este cargado en los procesos aislados.
- Sacar a `rsm-protocol` el contrato de arranque de `rsm-mediaproc` y `rsm-gpuproc` (argumentos, entorno,
  limites del canal, version), para que `rsm-host` no dependa de esos crates.
- Partir `rsm-sys`: el renderer lo enlaza por IPC, sandbox, ventanas y procesos, y con ello tambien TLS y
  red. Hoy `rsm-engine` llega a `rsm-sys` por `rsm-webapi-core -> rsm-crypto`.
- La hoja `rsm-clone` (formato del clonado estructurado), para que el broker valide mensajes y extraiga
  claves de IndexedDB sin enlazar el nucleo de `rsm-webapi`. Hasta entonces, `rsm-host` puede usar
  `rsm-webapi-core` (y el area de IndexedDB) en lugar de la fachada `rsm-webapi` para `validate_message`,
  y asi reducir superficie (no hecho).

**Propuesta original:**
Medido: `renderer/` solo usa `strings` y `media` del resto del crate; `media/` (proceso de medios) nada;
`host/` usa `strings`, `media`, `storage`, `inbox`, `idb`; `app/` usa todo.

| Crate nuevo | Contenido | Depende de |
|---|---|---|
| `rsm-renderer` | `renderer/` (proceso renderer: motor, compositor, fuentes) | engine, protocol, sys (IPC), gfx, text |
| `rsm-mediaproc` | `media/` (proceso de medios: Media Foundation, reproductores) | sys, media, protocol |
| `rsm-profile` | `profile`, `storage`, `idb` (almacen del navegador), `passwords`, `downloads`, `locale` | sys, codec, idb, url |
| `rsm-host` | `host/` (orquestacion de procesos, intermediario de red, marcos, puertos, sockets) | net, protocol, profile, sys, url |
| `rsmium` | `app/`, `ui/`, `strings`, `inbox`, `testmode`, `main` | todos |

Ganancia de seguridad: `rsm-renderer` es todo lo que corre en el sandbox, y su `Cargo.toml` prueba que no
depende de `rsm-net` ni del perfil. `cargo x comprobar` puede vetar esas dependencias (lista corta de aristas
prohibidas junto al grafo). Paso previo: `strings` (textos de la interfaz) lo usan renderer y host; se separa
la parte que necesita el renderer (mensajes de error de pagina) o se pasa por el protocolo.
Orden: mediaproc (no depende de nada del crate) -> renderer -> profile -> host.

## engine (18 700 -> fachada + 5 crates)

**Fase 1 (hecha, solo mover):** `rsm-canvas` (`canvas2d`), `rsm-anim` (`anim`) y `rsm-editing` (`edit`,
`fieldtext`, `forms`, `selection`), en capa 4, sin JavaScript, API web ni red (`prohibido`). Sus limites van
con ellos y `rsm_engine::limits` los reexporta. El motor baja de 19 900 a unas 16 800 lineas.

**Fase 2 (disenada, sin ejecutar; cambia codigo):**
- `rsm-svg` (`svg/`, unas 2 050): hoy recibe todo el estado de la vista (`view::Shared`), de la que lee la URL
  base y los sprites de `<use href=archivo#id>`; `hit::refine` recibe la `View`; y usa `content_box` y
  `padding_box` de `paint`. Diseno: un rasgo pequeno (`SvgRecursos`: URL base y sprites por URL) que la vista
  implementa; `hit::refine` se queda en el motor o recibe solo lo que usa (estilos y cajas); las dos
  funciones de caja pasan a svg (paint ya depende de svg).
  Condiciones de seguridad del rasgo: solo devuelve sprites del mismo origen que el documento (o los que ya
  admite hoy, sin ampliar); nada de imagenes ni lienzos de otro origen sin conservar su contaminacion; los
  limites `MAX_SVG_ITEMS` y `MAX_SVG_BYTES` van con svg con los mismos valores; revision de seguridad
  independiente antes de publicarlo.
- `rsm-resources` (`images`, `fonts`, `preload`, `pool`, unas 1 470): necesitan antes una base con el `Host`
  y el `Waker` del motor (hoy `host.rs`, que usa `autofill` y `compose`). `pictures` depende de `page` y
  `view` y se queda en el motor.
Medido: `canvas2d` no depende de nada del crate; `anim` solo de `limits`; `edit`, `fieldtext`, `forms`,
`selection` solo de `limits` y `util`; `svg` de `limits`, `util` y `view` (un tipo).

| Crate nuevo | Contenido | Depende de |
|---|---|---|
| `rsm-canvas` | `canvas2d` (rasterizado del lienzo sobre gfx) | gfx, text |
| `rsm-anim` | `anim` (transiciones y animaciones CSS) | css |
| `rsm-svg` | `svg/` (tras sacar de `view` el tipo que usa) | gfx, css, dom |
| `rsm-editing` | `edit`, `fieldtext`, `forms`, `selection` | text, layout |
| `rsm-resources` | `images`, `fonts`, `pictures`, `preload`, `pool` | image, text, svg, url |
| `rsm-engine` (fachada) | `page`, `view`, `paint/`, `script`, `scripted`, `input`, `controls`, `media`, `mediaui`, `compose`, `display`, `frames`, `dom`, `autofill`, `host` | todos |

Orden: canvas -> anim -> editing -> svg -> resources. `page.rs` (1 968) se parte por modulos (carga, recursos,
temporizadores) en un cambio aparte.

## css (17 100 -> 4 crates)
Medido: capas sin ciclos. `token`, `parser`, `util`, `limits` no dependen de nada; `selector` y `matching` solo
de ellas; los valores (`calc`, `color`, `values/`, `properties`, `shorthand`, `declaration`, `media`,
`custom`, `context`, `device`, `hints`) no dependen de la cascada.

| Crate nuevo | Contenido | Depende de | Lineas |
|---|---|---|---|
| `rsm-css-syntax` | `token`, `parser`, `util`, `limits` | - | 1 000 |
| `rsm-selectors` | `selector`, `matching` | syntax, dom | 1 900 |
| `rsm-css-values` | valores, propiedades, abreviaturas, declaraciones, consultas de medios | syntax | 9 900 |
| `rsm-css` (fachada) | `stylesheet`, `stylist`, `cascade`, `engine`, `shadow` | los tres | 4 300 |

Un solo arreglo previo: `declaration.rs` llama a `stylesheet::parse_declarations_only` (analisis de bloques de
declaraciones para `style=""`); esa funcion pasa a `rsm-css-values` junto a `declaration`. Es el corte mas barato: se puede hacer primero, para probar el procedimiento.

## Orden global
1. **css** (sin fase previa; valida el procedimiento de congelar, mover, reexportar y liberar).
2. **js** base -> syntax -> compiler (hecho); intl pendiente de separar calculo y registro.
3. **engine** hojas (canvas, anim, editing), luego svg y resources.
4. **browser**: mediaproc y renderer (ganancia de seguridad), luego profile y host.
5. **webapi**: fase 0 en cambios pequenos; despues fases 1 y 2. Es la mas larga y la que mas trabajo en curso
   puede romper: se planifica cuando no haya tareas abiertas en `rsm-webapi`.

Cada paso deja el arbol compilando, con `cargo x comprobar` limpio, `cargo x probar completo` verde y las suites
nocturnas sin bajar de `pruebas/minimos.txt`. Si un paso obliga a cambiar el comportamiento, no es un paso de
division: se para y se trata aparte.

## Pendiente: `tlv` en una hoja propia
`rsm_idb::tlv` (listas con etiqueta y longitud, y su corriente troceada) lo usan IndexedDB y Cache Storage. Hoy
`rsm-cache-wire` enlaza `rsm-idb` solo por eso. Moverlo a una hoja (`rsm-tlv`, capa 0) dejaria a `rsm-cache-wire` sin el
motor de IndexedDB. No se hace aun.
