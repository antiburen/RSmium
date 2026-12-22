# Arquitectura

## Procesos
- **Navegador** (privilegiado): ventana, pestanas, omnibox, perfil, red y politica de privacidad.
- **Renderer** (uno por sitio, en sandbox): HTML, CSS, JS, layout y pintura. Sin red ni disco:
  todo lo pide por IPC y el navegador valida cada mensaje como hostil.
- **Medios** (uno por renderer y perfil de aislamiento, solo mientras hay `<audio>` o `<video>`):
  ejecuta los decodificadores de Media Foundation. Recibe bytes y devuelve fotogramas y muestras.
- **GPU** (uno por perfil; el de incognito solo al abrir una ventana de incognito; si el usuario no lo
  apaga): tiene el controlador de la tarjeta grafica, compone las ventanas (DirectComposition) y decodifica
  video por DXVA (H.264 y HEVC). Sandbox del renderer mas win32k y `registryRead`. Si falla, todo sigue por
  software; tres caidas lo desactivan hasta reiniciar (`docs/GPU.md`).

Las paginas se pintan en memoria compartida que el navegador compone. Un renderer caido deja
la pestana en error sin afectar al resto.

## Aislamiento entre procesos del sandbox
Cada hijo (renderer, medios, GPU) tiene su propio AppContainer: un SID de paquete aleatorio, sin perfil, y su
propio directorio de objetos con nombre (`\Sessions\<n>\AppContainerNamedObjects\<SID>`), que crea el navegador
y entrega al token del hijo. El token se hace con `NtCreateLowBoxToken` de ntdll, que no esta documentada: es
el camino lowbox de Chromium (`CreateLowBoxToken` y `CreateLowBoxObjectDirectory` en `sandbox/win`), usado alli
desde Windows 8. Probado en Windows 11 (10.0.26300). Si esa llamada o cualquier otro paso falla, el hijo no se
lanza (`sys/src/sandbox.rs`, `launch`). Cuesta unos 30 µs por proceso (un perfil de AppContainer costaba 20 ms)
y no deja nada si el navegador se cae: los directorios son objetos temporales del nucleo. Ningun ACL puede
nombrar un SID de paquete fijo.

El proceso y su hilo inicial nacen con una DACL que solo admite a SYSTEM; antes de dejarlos correr reciben
primero la etiqueta de integridad media (`NO_READ_UP | NO_WRITE_UP | NO_EXECUTE_UP`) y despues la DACL que admite
a SYSTEM, al navegador y a ese hijo (la que tambien llevan sus hilos y objetos nuevos). Lo que el hijo crea con
nombre solo nombra a SYSTEM, a su SID de logon y a su SID de paquete, no al usuario. Ni otro hijo del mismo tipo
ni otro proceso de integridad baja del usuario pueden abrirlos, tampoco mientras nacen
(`sys/tests/sandbox_vecinos.rs`). El renderer, y el navegador antes de dejar correr a cualquier hijo que lo pida,
exigen LPAC (`WIN://NOALLAPPPKG` en el token).

## Marcos
El árbol de marcos de cada pestaña solo existe en el navegador (`rsm-host`, `frames.rs`). El documento de un marco es una página más del
renderer de su sitio; la clave de proceso es sitio, perfil y, si el marco es de otro sitio, sitio de nivel superior. Los documentos
sin red (`srcdoc`, `data:`) van con quien los escribió. Cada documento cargado tiene su propio runtime de JavaScript; el documento
inicial en blanco de un marco es otro realm del runtime de quien lo contiene (`rsm-webapi-core/blank.rs`), y cada ventana solo
reconoce como suyos los objetos de su realm.

El navegador fija el origen de cada documento, su sitio de nivel superior y su aislamiento, y aplica la política de incrustación
(`host/embed.rs`) antes de entregar nada. Un renderer nombra a otra ventana con una referencia relativa que el navegador
resuelve; el origen de un mensaje lo pone él. Hablar en nombre de una página ajena expulsa al renderer.

Los mensajes usan el formato de los workers (`webapi-core/worker.rs`), pasado a bytes por `webapi-core/message.rs`; el navegador comprueba su
forma. Los puertos transferidos se identifican en cada documento con números que reparte el navegador (`rsm-host`, `frames/ports.rs`): uno que
nadie entregó a una página no existe para ella.

Cada marco pinta en su superficie. El renderer que lo contiene dice dónde va, cómo se recorta y qué lo tapa; el navegador compone
y reparte el ratón con esos mismos datos, de modo que recibe el clic lo que el usuario ve.

## IndexedDB
Los datos viven en el navegador (`rsm-idb`), con un motor por perfil: el normal escribe un registro por particion y origen,
cifrado con DPAPI como el resto del perfil; el de incognito solo esta en memoria. El renderer tiene la API (`rsm-webapi-idb/idb.js`,
sobre primitivas de `idb.rs`) y habla con el motor por una corriente asincrona de listas (`rsm_idb::tlv`) en mensajes `Idb`;
los workers suben la suya por la ventana que los creo. La particion y el origen los pone el navegador; los identificadores de
conexiones, transacciones y peticiones los elige el renderer y el motor los comprueba. Las claves de los indices y las generadas
se evaluan sobre el clon guardado con funciones de `rsm-webapi` que el navegador le pasa al motor.

## Medios
```
red (navegador) --bytes--> proceso de medios --NV12 en memoria compartida--> renderer --> compositor
                                  |--muestras f32 en un anillo--> navegador --> WASAPI
navegador: reloj maestro (bloque de control que leen los otros dos)
```
- Los codecs son los de Windows. No estan en el renderer porque `MFStartup` falla sin leer el
  registro de la maquina, y el sandbox del renderer no se relaja por nada.
- Perfil **estricto** (MP4, MP3, AAC, WAV, FLAC): el sandbox del renderer mas las capacidades
  `registryRead` y `lpacAppExperience` (sin esta, cada salto de Media Foundation gasta ~300 ms de CPU;
  ver `docs/estado/medios.md`). Perfil de **extensiones** (WebM): ademas sin LPAC ni listas restrictivas en el
  token, porque Windows solo encuentra VP8/VP9, que vienen en un paquete, con la identidad del
  usuario. Cada perfil es un proceso distinto; el de extensiones solo se lanza para WebM y solo si el
  usuario lo permite en la configuración (apagado por defecto), y eso lo comprueba el navegador al lanzar.
- El proceso de medios no ve URL, cookies ni cabeceras, y lo que dice se valida como hostil. El
  renderer recibe los fotogramas en secciones de solo lectura. Si muere, sus elementos reciben
  `error` y nada mas.
- La descarga va por el intermediario de red con peticiones de rango y solo avanza hasta donde el
  proceso de medios pide; este guarda como mucho 16 MiB por reproductor.
- El dispositivo de audio lo abre el navegador, que solo recibe muestras ya decodificadas. Si nada
  va a sonar no se abre: un sumidero nulo lleva el ritmo.
- La maquina de estados de `HTMLMediaElement` (`rsm-media::element`) es pura: ni DOM ni procesos.
- Media Source Extensions: el renderer demultiplexa el MP4 fragmentado que anade la pagina (`rsm-media::fmp4`), decide que
  muestras quedan y calcula `buffered`; las muestras van, por el navegador, al proceso de medios, que las guarda y las
  decodifica como las de un archivo. No hay red: la URL `blob:` solo enlaza el elemento con su `MediaSource`.

## WebSocket y EventSource
```
pagina (JS) --Host::ws_*--> motor --ToBrowser::Ws*--> navegador (rsm-host: network/sockets.rs) --rsm_net::WebSocket--> servidor
                 <--WsNotice-- <--ToRenderer::Ws*--  (un hilo por conexion)
worker --Up::Ws*--> pagina (reparte por identificador) --> igual que arriba
```
- Las conexiones las abre solo el navegador. El renderer elige un numero de conexion por documento y pide abrir, enviar,
  cerrar y cortar; el navegador comprueba que la pagina y el documento son suyos, vuelve a validar la URL (esquema,
  contenido mixto, puertos vetados, red local sobre la IP resuelta, cookies con su politica de terceros) y aplica los
  limites (conexiones por pagina, por origen y en total, ritmo de envio, colas acotadas en bytes y mensajes de hasta 4 MiB por la
  IPC). Cada mensaje de vuelta lleva el documento: lo de uno anterior se descarta. Al navegar, cerrar la pestana o morir
  el renderer se cortan sus conexiones.
- `rsm_net::ws` es el cliente (RFC 6455 sobre HTTP/1.1); `wsframe` son las tramas y los mensajes, puros y probados con
  entradas hostiles. Un worker pide sus conexiones a la pagina que lo creo, como hace con `fetch`.
- `EventSource` no tiene ruta propia: va en JavaScript (`webapi-core/eventsource.js`) sobre `fetch` con cuerpo en streaming,
  en ventanas y workers.

## WebGL
```
pagina --WebGLRenderingContext (webapi)--> State::apply (webgl) --ordenes validas--> RemoteGl (renderer)
   --ToBrowser::Gl--> navegador (rsm-host: graphics/webgl.rs) --ToGpu::GlCommands (trozos de 4 MiB)--> proceso de GPU:
   Server (webgl-gpu): Assembler + State::apply otra vez --> Direct3D 11 (el dispositivo de la composicion)
   <--FromGpu::GlReply (Ok, Lost, Rejected, pixeles por franjas)-- navegador <--ToRenderer::Gl--
```
- El renderer nunca toca la GPU. Cada llamada se valida con el estado de GL de `rsm-webgl`; las que dan error se anotan
  para `getError` y no se envían. El proceso de GPU aplica cada orden recibida al mismo estado y, si alguna no pasa, el
  renderer miente: el contexto se pierde. Los sombreadores se compilan en los dos lados con el mismo compilador; el
  proceso de GPU traduce a HLSL y compila con `d3dcompiler_47.dll`.
- Formato: `rsm_webgl::gl::cmd` (órdenes) y `rsm_webgl::gl::remote` (peticiones y respuestas). Las lecturas de píxeles
  van por franjas que caben en un mensaje. El integrador da un `WebGlBackend` (`Host::webgl_backend`); `RemoteGl` lo
  implementa sobre una función que envía un mensaje y espera su respuesta, y el proceso de GPU crea un
  `rsm_webgl_gpu::Server` por contexto y le pasa el contenido de cada `GlCommands` (detalles en `docs/GPU.md`, 5.4).
- Direct3D esta en un solo sitio: `rsm_sys::gpu` (`gpu::gl` es lo que WebGL anade sobre el mismo dispositivo).

## Crates (cada uno solo depende de los anteriores que se indican)
| Crate | Depende de | Funcion |
|---|---|---|
| sys | - | Win32: ventanas, TLS (Schannel), CNG, IPC, sandbox, Media Foundation, WASAPI; Direct3D 11 y DirectComposition (`docs/GPU.md`); SIMD seguro (`simd`) |
| codec | - | inflate, gzip, zlib, brotli, checksums, base64 |
| url | - | URL Standard, origenes, sitio registrable |
| encoding | - | Encoding Standard: codificaciones, BOM, prescan y deteccion |
| net | sys, codec, url | HTTP/1.1 y HTTP/2, cookies, cache, HSTS |
| dom | - | arbol en arena |
| html | dom, encoding | tokenizador y construccion del arbol |
| css-syntax | - | tokenizador y cursor de CSS, utilidades de serializacion, limites frente a hojas hostiles |
| selectors | css-syntax, dom | selectores de nivel 4: analisis, especificidad y coincidencia con el DOM |
| css-values | css-syntax | valores, `calc()`, colores, tabla de propiedades, abreviaturas, declaraciones, `@media` |
| css | css-syntax, selectors, css-values, dom | fachada: hojas, cascada, estilos computados, invalidacion; reexporta la interfaz de los tres anteriores |
| js-base | - | base del motor JS: valor de 8 bytes, cadenas, conversion numero-texto, BigInt, tablas de Unicode |
| js-syntax | js-base | frente del motor JS: lexer, AST, parser con errores tempranos, expresiones regulares |
| js-compiler | js-base, js-syntax | compilador del motor JS: AST a bytecode, ambitos y capturas |
| js | js-base, js-syntax, js-compiler | VM, GC, builtins, `Intl` y modulos, sin conocer el DOM; reexporta `Value` de js-base |
| wasm | - | WebAssembly: decodificador, validador e interprete (sin JIT), almacen e instanciacion |
| webapi-wasm | wasm, js, webapi-core | API JS de WebAssembly (area de la API web) |
| image | codec | PNG, JPEG, GIF, WebP, BMP, ICO |
| idb | codec | IndexedDB: claves, formato de mensajes y motor de almacenamiento del navegador |
| crypto | sys | WebCrypto: algoritmos, formatos de claves (DER, JWK) y operaciones sobre las primitivas de CNG |
| cache-wire | idb | Cache Storage: formato de los mensajes entre renderer y navegador (valida quien recibe) |
| cache | sys, idb, cache-wire | Cache Storage del navegador: caches por particion, consultas, lotes, cuotas y relleno |
| text | codec | TrueType/CFF, shaping, rasterizado de glifos |
| gfx | text | display list y rasterizador |
| media | - | estado de `HTMLMediaElement`, formatos, MP4 fragmentado, YUV a BGRA, composicion, memoria compartida |
| layout | dom, css, text | arbol de cajas y fragmentos |
| codecs | (sys en pruebas) | decodificadores propios de WebM (Opus y VP9; VP8 y Vorbis en curso), solo para el proceso de medios |
| webapi-host | dom, css, webgl | contratos de la API web con el integrador: rasgo `Host`, lienzo 2D (`CanvasBackend`, trazados), WebGL (`WebGlBackend`) |
| webapi-core | url, dom, html, css, js, idb, crypto, webapi-host | nucleo de la API web: DOM, eventos, CSSOM, formularios, red, superficies del lienzo, workers, instalacion del global; llama a las areas por enganches (`areas.rs`) |
| webapi-webgl | dom, js, webgl, webapi-host, webapi-core | WebGL 1 y 2 para scripts |
| webapi-canvas | css, js, webapi-host, webapi-core | lienzo 2D para scripts: contexto 2D, `Path2D`, gradientes, patrones, `OffscreenCanvas`, `createImageBitmap` |
| webapi-idb | idb, js, webapi-host, webapi-core | IndexedDB para scripts (`idb.js`) |
| webapi-media | dom, js, media, webapi-host, webapi-core | `HTMLMediaElement`, pistas de texto y Media Source Extensions |
| webapi-crypto | crypto, js, webapi-core | WebCrypto (`crypto.subtle`, `CryptoKey`) |
| webapi-perf | js, webapi-host, webapi-core | línea de tiempo de rendimiento: `performance`, `PerformanceObserver`, entradas de navegación y de recursos (Resource Timing) |
| webapi | url, dom, html, css, js, webapi-host, webapi-core y las areas | fachada: `Window`, hilo de los workers, tabla de enganches; reexporta la interfaz de todos; geometria, red y almacenamiento los da el integrador |
| webgl | - | GLSL ES a HLSL, estado de GL de WebGL validado, órdenes y mensajes con el proceso de GPU |
| webgl-gpu | sys, webgl | ejecutor de órdenes de WebGL sobre Direct3D 11 y servidor de contextos (proceso de GPU) |
| editing | css, dom, url, text, layout | edicion de texto: campos, formularios (estado y envio), seleccion, busqueda y copia (sin JavaScript) |
| anim | css, dom, webapi-host | transiciones y animaciones CSS y de `Element.animate()` (sin JavaScript) |
| canvas | gfx, image, text, webapi-host | rasterizador del lienzo 2D (sin JavaScript; la contaminacion la decide webapi) |
| engine | los del renderer | ciclo de vida de la pagina, estilo, layout y pintura |
| protocol | - | mensajes navegador-renderer, con decodificacion que valida todo |
| host | sys, url, net, protocol, media, idb, gfx, text, webgl, webapi, strings, profile, mediaproc, gpuproc | broker: orquestacion de renderers y de los procesos de medios y GPU, intermediario de red, marcos, puertos, sockets, IndexedDB del navegador; nunca el renderer ni el motor (`prohibido`) |
| profile | sys, url, protocol | perfil del navegador (solo el broker): archivos cifrados, `localStorage`, contrasenas, descargas, idioma |
| renderer | sys, url, image, text, gfx, protocol, engine, media, webapi, webgl, strings | proceso renderer en sandbox: motores de las paginas, compositor, fuentes, identidad leida del entorno; nunca red, broker, perfil ni otros procesos (`prohibido`) |
| gpuproc | sys, media, protocol, webgl, webgl-gpu | proceso de GPU aislado: composicion de ventanas, video con DXVA, WebGL sobre Direct3D 11 |
| mediaproc | sys, media, protocol | proceso de medios aislado: Media Foundation sobre datos hostiles, solo habla con el navegador |
| strings | - | textos de la interfaz (sin tipos del broker); los usan renderer, broker y aplicacion |
| rsmium | todos | aplicacion, interfaz y orquestacion de procesos |
| xtask | - | herramientas del proyecto (`cargo x`): comprobaciones, niveles de prueba y minimos de suites |

## Flujo
bytes -> html -> DOM -> css -> layout -> display list (gfx) -> pixeles -> memoria compartida -> ventana

## Como trabajar en el proyecto a escala
El proyecto crece con muchos agentes en paralelo, cada uno en su copia, y un coordinador que fusiona.
Para que eso no colapse:

1. **Leer la ficha del crate** (`crates/<crate>/README.md`): proposito, dependencias permitidas, interfaz,
   invariantes de seguridad, como probarlo y archivos clave. Solo se tocan los crates de la tarea.
   Una dependencia nueva entre crates se declara en `pruebas/capas.txt` (capa y dependencias permitidas;
   `comprobar` falla si un `Cargo.toml` usa una no permitida o de una capa igual o superior) y en las fichas.
   La tabla de arriba es orientativa; la fuente de verdad es `pruebas/capas.txt`.
2. **Cada agente usa su propio `CARGO_TARGET_DIR`.** Las herramientas no usan git: lo que necesita un
   diff lo recibe por la entrada estandar.
3. **Mientras se trabaja:** `cargo x probar afectado <rutas>` (o con el diff por la entrada estandar)
   prueba los crates tocados y todos los que dependen de ellos, con el grafo de los `Cargo.toml`.
   `cargo x probar humo` (menos de un minuto en caliente) comprueba que el camino principal sigue vivo.
   Con varios agentes en la misma maquina conviene `RSM_PRUEBAS_PROCESOS=2` (o `--procesos 2`): las pruebas
   que lanzan renderers y procesos de medios se ejecutan con pocos hilos y de una copia en una copia.
   Una prueba que `probar` marca `INESTABLE` es un fallo (NORMAS, regla 9); `--repetir N` ayuda a reproducirla.
4. **Antes de entregar:** `cargo x comprobar` (formato, clippy, `unsafe`, dependencias, datos privados,
   etiquetas del protocolo, fichas) y `cargo x probar afectado`. El coordinador, sobre el diff de la
   entrega: `git diff | cargo x vigilar-pruebas`, `git diff | cargo x vigilar-alcance --declarados <lista>`
   y, antes de fusionar, `cargo x probar completo`.
   **Cada entrega enumera los archivos que toca** (una ruta por linea; es la lista de `--declarados`). Sin
   encargo expreso no se lanza nada que reescriba archivos fuera de esa lista (`cargo fmt` sin archivo,
   `cargo fix`, guiones sobre arboles): NORMAS, regla 10.
5. **Regla de pruebas** (NORMAS, regla 8): no se debilita una prueba para que pase; si hace falta, se
   declara y justifica en el informe. Cada correccion lleva su prueba de regresion. Las cifras de las
   suites externas estan en `pruebas/minimos.txt` y solo suben; `cargo x probar nocturno` las comprueba.
6. **Protocolo:** cada area tiene su rango de etiquetas declarado junto al enum (`crates/protocol/src/msg.rs`);
   un mensaje nuevo toma la siguiente libre de su area y un area nueva reserva un bloque de 100 desde 200.
7. **Estado:** lo que funciona y lo que no se anota en el archivo de su area en `docs/estado/`, nunca en
   un archivo comun. Un area nueva es un archivo nuevo enlazado desde `docs/ESTADO.md`.
8. **Archivos grandes:** `comprobar` avisa por encima de 2.000 lineas; se parte antes de seguir creciendo.
   La division de los crates grandes esta propuesta en `docs/DIVISION-DE-CRATES.md`.
   Contra los crates cajon de sastre, `pruebas/capas.txt` fija presupuestos de lineas por crate (25.000) y
   por modulo de primer nivel (6.000): aviso desde el 90 %, error al pasarse salvo excepcion con fecha de
   caducidad. `comprobar` muestra los crates mas grandes y cuanto han crecido desde la medida anterior.
9. **Contratos entre crates:** la interfaz publica de cada crate esta en `api/<crate>.txt` (`cargo x api` la
   regenera). `comprobar` falla si cambia sin actualizar el archivo, y `vigilar-alcance` senala todo cambio
   de `api/` y de `pruebas/capas.txt` para que lo revise el coordinador. Cambiar una interfaz es cambiar un
   contrato: se declara en la entrega.
10. **Presupuestos de binario y RAM** (`pruebas/presupuestos.txt`, maximos como los minimos): el tamano del
   ejecutable de release y lo que aporta cada crate (mapa del enlazador) y la memoria privada del navegador y
   de sus renderers en `pruebas/paginas/` (servidas en 127.0.0.1). `cargo x presupuestos` los mide; el
   nocturno falla si algo se pasa y sugiere bajarlos si sobra mucho. Subir un presupuesto se justifica como
   bajar un minimo (`vigilar-pruebas` lo senala).

## Pruebas a escala
- **Niveles:** `humo` (compilar todo y `pruebas/humo.txt`), `afectado` (crates tocados y sus dependientes),
  `completo` (todo el workspace) y `nocturno` (completo, suites externas con sus minimos y presupuestos).
- **Corredor propio:** `probar afectado|completo` compila con cargo y ejecuta los binarios de pruebas en
  paralelo (`--paralelo N`, por omision un cuarto de los nucleos, hasta 4). Orden: lo que fallo hace poco,
  los crates tocados y el resto de mas largo a mas corto segun el historial, para que el reparto acabe
  antes. Las pruebas que lanzan procesos (renderers, GPU, medios) van despues, una a una y con nada mas
  corriendo, porque son las mas sensibles a la carga. Lo que falla se repite a solas (`FALLA SIEMPRE` o
  `INESTABLE`; las dos son fallos). Las pruebas de documentacion las ejecuta cargo.
  `--cargo` vuelve a `cargo test` tal cual.
- **Historial:** cada binario deja una linea JSON (duracion, pruebas, resultado, fallos) en
  `<CARGO_TARGET_DIR>/rsm-xtask/historial.jsonl`, fuera del repositorio. `cargo x historial` muestra los
  mas lentos con su tendencia y los que han fallado o han sido inestables en sus diez ultimas ejecuciones.
  La salida de los intentos fallidos de cada `FALLA SIEMPRE` o `INESTABLE` queda en `rsm-xtask/fallos/`
  (los 100 archivos mas recientes) y el aviso dice su ruta.
- **CI:** en cada PR, `comprobar`, `humo` y `afectado` sobre el diff con la base; en cada envio a `main`,
  `completo`; cada noche, `nocturno`. `afectado` es exacto respecto al grafo de crates (un cambio fuera de
  los crates, en manifiestos o configuracion, prueba todo), asi que lo que se fusiona ha pasado todas las
  pruebas que podia cambiar. Para que dos PR fusionados a la vez no rompan `main` sin que nadie lo vea, la
  rama debe estar al dia con `main` antes de fusionar (proteccion de rama de GitHub, que se activa a mano), y
  el `completo` de cada envio a `main` y el nocturno lo vuelven a comprobar todo.
