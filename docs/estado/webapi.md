# webapi

**Resumen:** API web para scripts y módulos (grafos, mapas de importación, `import()`): DOM, Shadow DOM, custom elements, eventos, bucle de eventos, CSSOM, fetch, XHR, formularios y almacenamiento.

Conformidad medida con web-platform-tests (`dom`, `html/dom` y `domparsing`): 64 786 de 73 544 subpruebas (88,1 %).
La cifra la domina `html/dom`, casi todo reflexión de atributos (95,6 %); sin ese directorio es el 49,7 %.
El arnés solo termina en 722 de 1 302 archivos, sobre todo por la falta de iframes.

Archivos que no informan al arnés y no por un fallo nuestro:

- `html/dom/reflection-original.html` no usa `testharness.js`: tiene su propio arnés, que escribe los contadores en
  la página (acaba en unos 6 s; 170 790 comprobaciones superadas y 857 no). Cuenta aparte, como
  `wpt-webapi html/dom/reflection-original.html`.

Eventos a través de sombras, como el DOM y Chrome: lo que ve cada punto del camino (objetivo, `relatedTarget`, fase
`AT_TARGET` en los anfitriones aunque no burbujee) se fija al despachar, `composedPath()` solo oculta las sombras
cerradas y el camino se corta donde objetivo y `relatedTarget` se ven igual; entrar y salir con el ratón sigue el árbol
aplanado y llega al documento al entrar y salir de la ventana. `window.event` es el evento del oyente en marcha de cada
ventana (dentro de una sombra no cambia). `elementsFromPoint` sigue el orden de pintado; en un `<svg>` en línea solo
da la forma de encima.

`document.open()`, `write()` y `close()` actúan como en Chrome también sobre el documento ya cargado de la página: `open`
borra oyentes y manejadores (los globales y los temporizadores siguen), vacía el documento y lo escrito se analiza y se
maqueta según llega; `write` sin punto de inserción lo abre solo, salvo desde un script externo o de módulo y al irse de
la página; `close` da en el acto `DOMContentLoaded`, `load` y `pageshow`. Abierto desde otra ventana, la URL pasa a ser la
de esta; la CSP y el `sandbox` del documento siguen, y se suman los `<meta>` de CSP que se escriban. Difiere de Chrome: con el análisis de red en
marcha y fuera de sus scripts (un temporizador, por ejemplo) no hace nada, en vez de abortarlo.

Un `<meta http-equiv=content-security-policy>` que un script pone o cambia bajo un `<head>` del documento rige desde ese
momento (scripts, `eval`, red y lo que pide y pinta el motor) y quitarlo no lo retira, como en Chrome; en el cuerpo o en
un árbol de sombra no cuenta. Diferencias: lo que el motor pide en el mismo turno, antes de ponerlo, también se juzga con
él; con más de 64 políticas acumuladas, el documento lo niega todo. El navegador recibe cada una: su `frame-src` (o
`child-src`, o `default-src`) decide qué entra en los marcos, su `form-action` qué formularios salen (todo POST cuenta
como envío; un GET de un renderer comprometido que no lo marque pasa por un enlace), y los marcos `srcdoc`, `blob:` y
`data:` la heredan si estaba puesta al crearlos (los `about:blank` ya lo hacían). `sandbox`, `frame-ancestors` y `report-uri` no cuentan en un
`<meta>`.

Custom elements y Shadow DOM, medidos con web-platform-tests (`custom-elements`, `shadow-dom` y `dom`), antes y después
de incorporarlos: `custom-elements` del 0,4 % al 70,2 % (3 169 de 4 514 subpruebas), `shadow-dom` del 2,7 % al 34 % (366 de 1 078) y `dom`
del 61,4 % al 62,1 %. Lo que falta en `shadow-dom` es sobre todo foco, `relatedTarget` y propuestas aún en borrador.

Contra la huella digital: `navigator` y `screen` dan valores genéricos y redondeados, `performance.now` tiene
0,1 ms de resolución, `visualViewport` repite `innerWidth`/`innerHeight` con escala 1, `document.fonts` no enumera
fuentes y no existen `deviceMemory` ni `getBattery`. `userAgentData` solo existe si el integrador da la
identidad (`set_ua_data`), con las mismas marcas que sus cabeceras `Sec-CH-UA`. El navegador no manda ninguna de las dos
por defecto: con la marca RSmium, Reddit pide demostrar que se es humano (medido 7 de 7 cargas; sin ellas, 0 de 6).

`navigator.connection` (`NetworkInformation`, también en workers) da lo mismo que Chrome de escritorio: `effectiveType`,
`rtt`, `downlink`, `saveData` (siempre `false`) y `onchange`, sin `type` ni `downlinkMax`. Los valores salen de lo que
mide la red del proceso, solo de respuestas cuyos tiempos ya ve la página (las que pasan `Timing-Allow-Origin`): la mediana
de los 20 últimos RTT de HTTP y de los 20 últimos caudales de cuerpos de 32 KiB o más. Se dan como en Chromium
(`NetworkStateNotifier::RoundRtt` y `RoundMbps`): por un ruido de 0,90 a 1,10 en pasos de 0,01, fijo por host y por una
sal del proceso (de 1 a 20); después, el RTT al múltiplo de 50 ms más cercano, como mucho 3000, y el caudal al de
50 kbit/s, como mucho 10 Mbit/s. `effectiveType` sale solo del RTT con los umbrales de Chrome (272, 1420 y 2010 ms). Sin
observaciones, los valores por defecto de Chrome para una conexión desconocida (115 ms y 1961 kbit/s: 100 ms y 1,95). El
hash del host no es el de Chrome (FNV-1a), así que el ruido de un mismo host no coincide con el suyo. Falta el evento
`change`. YouTube arranca su estimador de ancho de banda con `downlink`: sin él no manda su estimación al servidor de vídeo.

`navigator.permissions.query({name})` (en `rsm-webapi`, `permissions.rs`) contesta lo que da Chrome con un perfil sin
decisiones, comparado con Chrome sin cabeza: el estado depende del nombre, del contexto seguro, de si es un marco y de si
el origen es opaco, salvo `notifications` (y `push`), que dice lo mismo que `Notification.permission`. Los nombres
desconocidos rechazan con `TypeError`. Pendiente: el evento `change` de `PermissionStatus` (su `state` de notificaciones
sí es el actual); en los marcos, el atributo `allow` y si son del mismo origen que la ventana superior (hoy se contesta
como en uno de otro origen sin `allow`); y los workers.

Lo que Chrome expone y una página puede leer, con sus valores y lo que revela de quien navega (el modo antihuella
opcional, que vendrá más adelante, podrá recortarlo; por defecto se comporta como Chrome):

- `performance.memory` (`MemoryInfo`, sin global, como Chrome): el heap de JS de la página redondeado a los 100 cubos
  de Blink (de 10 MB a 4 GB), con el límite fijo de V8 en 64 bits (3 760 000 000 tras redondear) y la lectura guardada
  20 minutos por hilo. Revela poco: un tamaño grueso del heap de la propia página, nada del equipo ni de otras pestañas.
- `Notification`: `permission` refleja desde el primer script la decisión guardada para el origen (`"default"` si no la
  hay; `"denied"` sin contexto seguro, en un marco o con origen opaco, sin preguntar). `requestPermission()` pregunta en
  la propia pestaña, con la interfaz del navegador y nunca con un diálogo del sistema, una sola vez aunque se llame
  muchas, y la respuesta se recuerda para el origen. Incógnito, como Chrome: no hereda lo concedido y sí lo bloqueado;
  las notificaciones se deniegan sin preguntar tras 1 o 2 segundos con la pestaña a la vista, y lo decidido allí se
  olvida al cerrar su última ventana. Una pestaña muestra sus preguntas de una en una (hasta cuatro esperando). Revela la
  decisión del usuario para ese origen, como en Chrome. `new Notification()` valida como Chrome y lanza `error`: aún no
  se muestran notificaciones. Pendiente: que un documento ya cargado note lo decidido después en otra pestaña o al
  restablecer los permisos (hasta recargarlo).
- `chrome.loadTimes()`, `chrome.csi()` y `chrome.app` (solo con `window.chrome`): formas de Chrome, `tran` 15 y `app`
  no instalada, fijos; el protocolo, la clase de navegación (`"Reload"`, `"BackForward"` u `"Other"`) y los instantes
  son los mismos que dan `performance` y su entrada de navegación, así que no revelan nada nuevo.
- `screenX`/`screenY`, `outerWidth`/`outerHeight`: la posición y el tamaño reales de la ventana del navegador en px
  CSS, ya en el primer script de una pestaña nueva (antes valían los del viewport hasta el primer pintado). Revelan
  dónde está la ventana y, con `screen`, algo de la disposición de los monitores, igual que en Chrome.

Lo antiguo que Chrome 159 conserva (`compat/legacy.rs`), con sus formas: `webkitURL` y `WebKitMutationObserver` (las
mismas interfaces), `styleMedia`, `window.external` (sus dos métodos tampoco hacen nada en Chrome), `offscreenBuffering`,
`TextEvent` con `initTextEvent` (solo lo crea `createEvent`: al teclear no se despacha `textInput`) y
`location.ancestorOrigins`, con los orígenes que cuenta el navegador (`null` los opacos, sin que `referrerpolicy` los
oculte). `DOMStringList` es una sola, la de la plataforma, también para IndexedDB. Diferencias: `ancestorOrigins` está en
`Location.prototype`, como los demás miembros de `location`.

También `captureEvents` y `releaseEvents` (no hacen nada), `webkitRequestAnimationFrame` y
`webkitCancelAnimationFrame`. No están `window.find`, `print`, `webkitRequestFileSystem`, `webkitMediaStream`,
`navigator.getUserMedia`, `webkitGetUserMedia`, `webkitTemporaryStorage`, `DeviceMotionEvent` ni
`DeviceOrientationEvent`.

Lo que una colección da por índice o por nombre no lo puede cambiar el script (`rsm-js`, para toda clase con interceptor
de lectura y sin escritor, y para las que llevan sus índices puestos): escribir se ignora (en estricto, `TypeError`),
tampoco vale `defineProperty` ni `delete`, no se crean índices fuera de rango y no se pueden congelar, como en Chrome.
Diferencias: `Reflect.set` y `Reflect.defineProperty` dan `false` (Chrome `true` sin hacer nada); los nombres de
`form.elements` y `select.options` no se enumeran; `dataTransfer.files` es un array congelado y
`dataTransfer.items` ignora la escritura sin lanzar; en `window`, `window[50] = x` crea una propiedad.

`document.nombre` (`named.rs`): `<embed>`, `<form>`, `<iframe>` (su ventana), `<img>` y `<object>` por `name`, y por
`id` un `<object>` y un `<img>` con `name`; varios dan una `HTMLCollection` viva, y `window.nombre` hace lo mismo con
cualquier `id`. Tapan lo que `document` hereda (`<img name=body>`), no `location`. El motor solo consulta los nombres
que han aparecido: lo demás (`createElement`, o lo que no exista) sale del caché como antes. Pasados 4 096 nombres,
los que ya no da ningún elemento (ni suelto) se quitan. Diferencias con Chrome:
`delete document.nombre` no la quita; lo que la página hubiera puesto en `document` con ese nombre reaparece al quitar
el elemento; `window.nombre` de un marco usa el atributo `name`, no el `window.name` que se ponga dentro;
`document.location` está en el prototipo.

No están, a propósito (no hay funciones vacías): `webkitMediaStream`, `navigator.getUserMedia` y `webkitGetUserMedia`
(todavía no se captura de cámara ni micrófono; ver «Cámara y micrófono»), `webkitRequestFileSystem`, `navigator.webkitTemporaryStorage`; `defaultStatus` tampoco
existe en Chrome.

Custom elements: definición, mejora (también de los elementos del parser), reacciones con su pila de colas y la cola de
respaldo, elementos personalizados integrados (`is`), `:defined`, `disabledFeatures` y `ElementInternals` con
`shadowRoot` y `states`. El reflejo de ARIA (`role` y `aria*`, también las referencias a elementos) está en
`Element` y en `ElementInternals`; no hay árbol de accesibilidad que lo lea (ni `ariaNotify`). Shadow DOM: `attachShadow`, slots con asignación por nombre y manual, `slotchange`,
`composedPath` y redirección de eventos, `getRootNode({composed})`, hojas construidas (`new CSSStyleSheet`,
`replace`) y `adoptedStyleSheets`. Los elementos con `id` (y los `embed`, `form`, `img` y `object` con `name`) son
propiedades de la ventana, por detrás de los globales reales y de lo que haya en la cadena de prototipos (como en Chrome).

Eventos de usuario, como en Chrome: los manejadores `on*` cuelgan de `HTMLElement`, `SVGElement`, `MathMLElement`,
`Document` y la ventana (no de `Element`); existen `which`, `layerX`/`layerY`, `wheelDelta`, `fromElement`/`toElement`,
`sourceCapabilities`, `DragEvent` y los tipos antiguos (`webkitAnimationEnd`, `mousewheel`...). La captura del puntero
(`setPointerCapture`) es real: el motor manda a quien la tiene los eventos del ratón y avisa con `gotpointercapture` y
`lostpointercapture`; el ratón es el único puntero. Sin pantalla táctil, como Chrome: están `Touch`, `TouchEvent` y
`TouchList`, sin `ontouchstart` ni `createEvent('TouchEvent')`.

Marcado y árbol: `getHTML` (con las raíces de sombra que se pidan), `setHTMLUnsafe` y `Document.parseHTMLUnsafe`
(con Shadow DOM declarativo; `DOMParser` e `innerHTML` no lo admiten), y `moveBefore`, que cambia un nodo de sitio sin
desconectarlo (no pierde el foco, los marcos no se recargan y los elementos personalizados reciben
`connectedMoveCallback`); no conserva el estado de las animaciones y transiciones CSS. No hay `setHTML` (Sanitizer).

Texto: `caretPositionFromPoint`, `caretRangeFromPoint` y `Selection.modify` (todas sus unidades, sobre las paradas
visibles del cursor) necesitan la maqueta del motor; en una ventana sin él dan `null` o no hacen nada.

XPath 1.0 (`document.evaluate`, `XPathEvaluator`, `XPathExpression`, `XPathResult`) con analizador propio y topes de
tamaño (64 KiB), profundidad, nodos y tiempo (cuenta contra el presupuesto del script). No hay contexto en un `Attr`
suelto ni XSLT.

`document.all` es un `HTMLAllCollection` vivo que emula `undefined` (`typeof` da `"undefined"`, es falso y `== null`), como en
los navegadores; el saneador de plantillas de Polymer de YouTube lo usa de centinela. Se puede llamar (`document.all('x')`).

Módulos: se descargan en paralelo con CORS, cada uno pasa por la CSP y por `integrity` (atributo o mapa de importación), y
los que fallan por la red se pueden reintentar. Límites por página: 10 000 módulos, 1 000 niveles, 32 MiB por módulo y
128 MiB en total. No admiten CSS (`type: "css"`) y la CSP no se vuelve a comprobar tras una redirección.

Workers dedicados (`new Worker(url, {type, name, credentials})`, clásicos y de módulo, desde URL del mismo origen,
`blob:` y `data:`; el script principal se pide en modo `same-origin`, asi que no sigue una redirección a otro origen,
y un worker `data:` nunca está aislado): cada uno con su `Runtime`, su hilo (4 MiB de pila, comprobado en el sandbox real), su bucle de eventos,
64 MiB de heap y sin tope de tiempo por tarea, como Chrome (no bloquea la página; lo paran `terminate()` y que
la página se cierre o navegue, también en un bucle de WebAssembly). Chrome tampoco lo pone a los `SharedWorker`; a los
service workers sí (los para tras unos minutos con un evento sin acabar; ver `service-workers.md`). Dentro hay `self`, `WorkerGlobalScope`, `WorkerNavigator` (los mismos valores genéricos
que la ventana, con `mediaCapabilities`), `WorkerLocation`, `importScripts`, `fetch`, XHR, temporizadores, `crypto`, `performance`, `Blob`, `URL`,
`TextEncoder`... (las mismas clases de la ventana, sin las del documento). Toda su red pasa por el `Host` de la página.
Mensajes con clonado estructurado entre hilos y transferencia de `ArrayBuffer` (sin copia) y `MessagePort` (también entre
dos workers); `WebAssembly.Module` y, con `crossOriginIsolated`, `SharedArrayBuffer` y `WebAssembly.Memory` compartida
viajan a los workers dedicados de la página (la misma memoria, sin copia) y a `structuredClone`; fuera del grupo de
agentes (otra ventana de otro proceso, IndexedDB, `history.pushState`) dan `DataCloneError`. Por todos los caminos
(`structuredClone`, `postMessage`, `MessageChannel`, `BroadcastChannel`, el historial, IndexedDB y entre una ventana y los
documentos en blanco de sus marcos, puertos incluidos) se clonan `Blob` y `File` (sin copiar sus bytes dentro del proceso),
`ImageData`, `ImageBitmap`, `CryptoKey`, `DOMRect`, `DOMPoint` y `DOMMatrix` (y sus versiones de solo lectura),
`DOMException` y los errores con su `cause` (un `FileList` tambien); `DOMQuad` no existe; `Atomics.wait` solo en los
workers; errores sin capturar llegan al `Worker` como `ErrorEvent`; `terminate()` corta también un bucle infinito o
una espera de red (y aborta sus peticiones); CSP `worker-src` (con `child-src`, `script-src` y `default-src` de respaldo).
Límites por página: 64 workers vivos, 64 MiB de heap cada uno y 768 MiB entre todos, contados según se usan: su montón
(con los `ArrayBuffer`), sus `SharedArrayBuffer`, sus lienzos, sus `ImageBitmap` y los bytes de sus `Blob` (la memoria de
WebAssembly no: va contra el tope de WebAssembly del proceso, como en la ventana). Cuando se acaban,
la reserva falla con `RangeError` sin tirar la página, y un worker nuevo que no cabe recibe `error`; al acabar un hilo,
de la forma que sea, se devuelve lo suyo. No cuentan los cuerpos de respuesta sin leer de su red ni los mensajes en
cola; el `SharedWorker` y el service worker van en su propia página oculta, con su propio total. Colas de
mensajes del worker sin leer de 64 MiB o 65 536 mensajes (el worker espera; lo que la página manda al worker no tiene tope ni se descarta: es memoria suya, como en los navegadores). Medido: 8 workers
arrancan y responden en 13 ms; cada uno parte de unos 2 MiB de heap. Como en Chrome, el recolector no termina nunca un
worker: un `Worker` que nadie escucha ni alcanza se recoge y su hilo sigue (ocioso no gasta CPU, pero cuenta para el
límite) hasta `terminate()`, `close()` o irse el documento; los mensajes que esperaban en un puerto viajan con él al transferirlo. web-platform-tests de `workers`
(a través del motor, sin los manejadores en Python del servidor de WPT): 519 de 963 subpruebas (53,9 %); lo que falta es
sobre todo workers anidados y pruebas que necesitan esos manejadores (medido antes de que hubiera `SharedWorker`).

`SharedWorker` (`new SharedWorker(url, nombre o {name, type, credentials})`, clásico y de módulo, del mismo origen,
`blob:` o `data:`): lo
comparten los documentos de la misma clave (incógnito, sitio de arriba, si hay un antepasado de otro sitio, origen, URL y
nombre), también entre pestañas, y se cierra al irse el último, sin los 5 s de Chrome. El global es
`SharedWorkerGlobalScope` (`connect`, `name`, `close`), con los límites y la red de un worker dedicado. `error` con otro
tipo o credenciales para la misma clave, si el script no carga o pasado el tope (16 por origen y sitio de arriba, 32 en
total, 256 conexiones cada uno). Faltan: workers dentro de él y la consola del worker en la de sus documentos. Rige la
CSP de la respuesta de su script, no la de sus documentos, en el renderer y en el navegador (que la lee él de la
respuesta); los `import` estáticos de un módulo los juzga la `worker-src` de quien lo crea, como en Chrome.
Uno `blob:` o `data:` hereda la CSP de quien lo crea (cabeceras y `<meta>`), que el navegador toma de su registro; el de
`data:` tiene origen opaco. El script de un `blob:` (hasta 64 MiB) lo manda la ventana que lo creó y solo cuenta al
crear el worker. Diferencias con Chrome: una URL `blob:` solo la puede leer la familia de ventanas que la creó (desde
otra pestaña solo se conecta a un worker vivo), y en el renderer la `'self'` heredada no admite nada en un worker `data:`
(como en un `Worker` `data:`).
No se comprueba COEP. Si muere su renderer, los puertos quedan mudos.

Bucle de eventos (ventana y workers): como el planificador de Chrome, las tareas se sirven por el orden en que quedan
listas, sea cual sea su origen, así que una cadena sin fin de mensajes (`MessageChannel`, el planificador de React) no
deja sin turno a temporizadores, `postMessage`, workers ni marcos en blanco. Un temporizador con espera entra al verlo
vencido entre dos tareas; un mensaje al puerto que se está atendiendo, al acabar esa tarea, y también los que ya
esperaban para un puerto cuando se entrega el primero (salen seguidos, como en Chrome). El `timeout` de
`requestIdleCallback` vence aunque no haya reposo, y la entrada del usuario no retrasa el fotograma más de 100 ms.
Diferencias con Chrome: un temporizador que ya venció cede siempre ante lo que se encoló antes de verlo (Chrome además
puede dejar pasar mensajes mandados después) y no hay prioridades entre fuentes (Chrome adelanta la entrada).

Memoria dentro de una tarea: según el recolector los da por muertos, se sueltan los datos nativos de los objetos que no
tienen nada que cerrar (eventos, URL, cabeceras, rectángulos, `Blob`...), al crear el siguiente. Los de peticiones,
respuestas, puertos, sockets, observadores, rangos y lienzos esperan a que la tarea acabe.

Precisión de los temporizadores: si a uno de una página a la vista le faltan menos de 100 ms, la espera del renderer (y
la de los workers de ese documento) es de alta resolución (`rsm_sys::wait`), y `setTimeout(f, 4)` encadenado corre
cada 4-5 ms, como en Chrome. Sin temporizadores o en segundo plano se espera como siempre (saltos de unos 15,6 ms).
`performance.now()` y `Date` no cambian. Con temporizadores activos, `requestAnimationFrame` va a unos 16 ms en lugar
de 16,7. Los workers de un marco `about:blank` no afinan sus esperas.

WebSocket (`WebSocket`, `CloseEvent`; ventana y workers): estados, `open`/`message`/`error`/`close`, `binaryType`
(`blob` y `arraybuffer`), `bufferedAmount` (baja cuando el navegador confirma que salieron los bytes), `protocol`,
`extensions`, `close(code, reason)` con sus excepciones y CSP `connect-src` (con `default-src`; `ws:` se compara como `http:`
y `wss:` como `https:`). La conexión la abre solo el navegador (`rsm-host`, `network/sockets.rs`): el renderer pide abrir, enviar, cerrar
y cortar por IPC, y el navegador valida origen, sitio de nivel superior, contenido mixto (`ws:` desde `https:` lanza
`SecurityError`), red local, cookies y límites: 128 conexiones por página, 128 por sitio de nivel superior, 64 por origen y 255 por perfil (como Chrome, que las cuenta por contexto de red; incógnito aparte), ritmo de envío, colas acotadas en
bytes y mensajes recibidos de hasta 128 MiB, en trozos por la IPC (uno mayor hace fallar la conexión; lo que se envía admite hasta 8 MiB pendientes, todo en un mensaje o repartido); al navegar o cerrar una pestaña se cortan
sus conexiones. Desde un worker, todo pasa por la página. `EventSource` (ventana y workers, en `eventsource.js` sobre el
`fetch` con cuerpo en streaming): análisis del flujo (BOM, CR/LF/CRLF partidos entre trozos, comentarios, `event`, `data`,
`id`, `retry`), eventos de confianza con nombre y `MessageEvent` (`origin`, `lastEventId`), `withCredentials`, `close`,
reconexión tras `retry` (3 s por omisión) con `Last-Event-ID` y fallo definitivo si la respuesta no es 200 con
`text/event-stream`. Tope de 16 MiB por línea o evento. web-platform-tests de `eventsource` contra un servidor propio en
Python que imita los manejadores de wptserve: ver el informe de la entrega; las de `websockets` necesitan manejadores
`.py_wsh` de pywebsocket y no se pudieron ejecutar.

Canvas 2D (`getContext('2d')`, `OffscreenCanvas` también en workers, `transferControlToOffscreen`): estado completo,
transformaciones, trazados y `Path2D` (con datos SVG), relleno y trazo con guiones, uniones y extremos, gradientes
lineales, radiales y cónicos, patrones, texto (`fillText`, `strokeText`, `measureText` completo, con las mismas fuentes y
la misma selección que el layout), `drawImage` desde `img`, `video`, `canvas`, `OffscreenCanvas` e `ImageBitmap`,
`getImageData`/`putImageData`, sombras, las 26 operaciones de composición y mezcla, `filter` (blur, color y
`drop-shadow`), `clip`, `isPointInPath`/`isPointInStroke`, `toDataURL`, `toBlob`, `convertToBlob`, `ImageData`,
`createImageBitmap` (también desde `Blob`). Rasteriza `rsm-gfx` sin `unsafe`: cada orden en una capa de su tamaño que se
compone sobre el lienzo; la página pinta la instantánea del lienzo sin copiarla, y redibujarlo solo daña su caja.
- Contaminación: una imagen de otro origen sin CORS (o un lienzo o patrón contaminados) impide leer los píxeles
  (`SecurityError`).
- Huella digital: lo que leen los scripts (`getImageData`, `toDataURL`, `toBlob`, `convertToBlob`) lleva una
  perturbación mínima y estable por sitio y sesión: en uno de cada 32 píxeles visibles, elegido con una clave SipHash
  aleatoria del proceso (uno por sitio) mezclada con el sitio, la posición y el color, cambia el bit menos significativo de
  un canal. El mismo dibujo da lo mismo en el mismo sitio y sesión; ningún color cambia en más de 1. `measureText` usa
  las fuentes que ya expone el layout, así que no revela más.
- Límites: 384 MiB de píxeles de lienzos por página (incluidos sus workers), lados de hasta 32 767, 4 096 niveles de
  `save()`, 4 Mi puntos por trazado; lo que no cabe se queda sin píxeles (`toDataURL` da `data:,`).
- Comparado con Chrome 159 en 12 escenas propias de 300×200: diferencia media por canal de 0 a 2,4 (el texto, por el
  hinting) y como mucho un 2,6 % de píxeles con más de 32 de diferencia. web-platform-tests de `html/canvas/element`:
  1 813 de 3 851 subpruebas (47,1 %); las secciones de la API básica están entre el 82 y el 100 % (estado,
  transformaciones, composición, sombras, trazados, estilos, imágenes, píxeles); lo que baja la cifra son propuestas
  (`drawElementImage`, capas, HDR, gama amplia), el texto con fuentes web y `ImageBitmap` desde vídeo o con EXIF.
- Extremo a extremo: una demo de Chart.js 4 (barras, rosco y líneas con relleno) se ve como en Chrome. En
  stackoverflow.com la verificación de Cloudflare ya no falla con `undefined is not a constructor`: ahora pide
  `contentWindow.eval` de un iframe (`Cannot read properties of null (reading 'eval')`), que necesita iframes con documento.

Flujos (`rsm-webapi-streams`, escritos en JavaScript): `ReadableStream` (también de bytes, con lectores BYOB),
`WritableStream`, `TransformStream`, estrategias de colas, contrapresión, `pipeTo`/`pipeThrough` (con sus opciones y
`signal`), `tee`, iteración asíncrona, `TextEncoderStream`, `TextDecoderStream`, `CompressionStream` y
`DecompressionStream` (`deflate`, `deflate-raw`, `gzip`; sin `brotli`, como Chrome 159) y transferencia por
`postMessage` (ventana, puerto y worker). Límites: la compresión sale entera al cerrar (la descompresión, trozo a trozo),
con tope de 256 MiB; `structuredClone` no transfiere flujos; sin `ReadableStream.from` (Chrome 159 no lo tiene); llamar
al constructor sin `new` da el mensaje del motor, no el de Chrome. web-platform-tests de `streams`, `compression`,
`encoding/streams`, cuerpos de `fetch` y `FileAPI/blob`: 4 700 de 5 555 subpruebas (antes 2 237 de 5 454).
El cuerpo de `Response` y `Request` sigue el estándar: mirar `body` no lo gasta (`bodyUsed` solo cambia al leer o cancelar el
flujo), `clone()` lo bifurca y `text()`, `json()`... lo leen entero aunque la página ya tomara `body`. YouTube clona así la
respuesta de `get_watch`; antes fallaba y la página del vídeo salía como «Conéctate a Internet».
Un `ReadableStream` como cuerpo de una petición (también el `body` de un `Request` pasado como init, `fetch(url, request)`)
no se sube: sin `duplex: 'half'` es un TypeError y, con él, `fetch` falla con «Failed to fetch». Es lo que hace Chrome por
HTTP/1.1; por HTTP/2 Chrome sí sube flujos. `Request.duplex` es siempre `half`.
El cuerpo de la respuesta de un `fetch()` llega según se lee: el navegador entrega como mucho 1 MiB sin leer por petición
(32 MiB por proceso, y un trozo más a cada petición que no tenga nada pendiente) y entonces deja de leer de la red (en
HTTP/2, de abrir la ventana del flujo). `text()`, `json()`... lo quitan: esperan el cuerpo entero. Cancelar el flujo de
`body` corta la descarga. No se frenan XHR (guarda la respuesta entera, como Chrome), las peticiones con `integrity` ni
las del motor (documentos, scripts, imágenes).

Trusted Types: `trustedTypes` (`TrustedTypePolicyFactory`) con `createPolicy` (sujeta a la directiva CSP `trusted-types`:
nombres, `'none'`, `'allow-duplicates'`, `*` y una sola política `default`), `TrustedHTML`, `TrustedScript` y
`TrustedScriptURL`, `isHTML`/`isScript`/`isScriptURL`, `emptyHTML`/`emptyScript`, `getAttributeType` y `getPropertyType`.
`eval` de un `TrustedScript` ejecuta su texto, como en Chrome (BotGuard, la atestación de YouTube, se ejecuta así).
Con `require-trusted-types-for 'script'` los sumideros exigen el valor de su tipo (`innerHTML`, `outerHTML`,
`insertAdjacentHTML`, `document.write`, `setHTMLUnsafe`, `parseHTMLUnsafe`, `DOMParser`, `createContextualFragment`,
`srcdoc`, `src` y texto de los `<script>` (también de SVG), atributos de manejador, `execCommand('insertHTML')`, `eval` y
`Function`, temporizadores con cadena, `Worker`, `importScripts` y las URL `javascript:`), también en los workers: una
cadena pasa por la política `default` y, sin ella, avisa (`securitypolicyviolation`, `trusted-types-sink`) y se
rechaza; con `Content-Security-Policy-Report-Only` solo avisa. `'trusted-types-eval'` vale como en el estándar.
Los manejadores son los `on*` que Chrome conoce, en elementos HTML, SVG y MathML; con la exigencia, un `on*` de otro
nombre admite cadenas pero no se ejecuta.
`navigator.userActivation` sigue a los gestos de verdad del usuario (activación transitoria de 5 s, como Chrome) y las
barras de la ventana (`locationbar`, `menubar`, `toolbar`...) son `BarProp` visibles.

Pantalla completa: `requestFullscreen`/`exitFullscreen` con sus promesas, `fullscreenElement` (también en raíces de sombra),
`fullscreenEnabled`, `fullscreenchange`/`fullscreenerror`, los nombres `webkit*`, `:fullscreen`, `::backdrop` y los marcos con
`allow="fullscreen"`; la cabecera `Permissions-Policy` la quita o la limita. Exige un gesto del usuario, que se gasta. El navegador enseña unos segundos el origen (sin perder nunca el
dominio registrable) y cómo salir, y vuelve a enseñarlo al llevar el ratón arriba. Sale con Esc (la página no ve la tecla), F11,
al cambiar de pestaña, abrir otra ventana, navegar, abrir un diálogo, preguntar un permiso o usar la barra de direcciones; no
cuenta con el renderer. El botón de los controles de `<video>` y la tecla F usan lo mismo.

Bloqueo del puntero: `requestPointerLock` (con `unadjustedMovement`, movimiento sin la aceleración del sistema) y su
promesa, `exitPointerLock`, `pointerLockElement` (también en raíces de sombra), `pointerlockchange`/`pointerlockerror`,
`movementX`/`movementY` (con y sin bloqueo) y los marcos aislados, que necesitan `allow-pointer-lock`. Exige un gesto
del usuario, salvo para volver a pedirlo tras soltarlo la propia página. El navegador enseña unos segundos el origen y
cómo recuperar el ratón (a pantalla completa, en el mismo aviso). Lo suelta Esc (la página no ve la tecla), y
cambiar de pestaña o ventana, perder el foco, un diálogo, una pregunta, una navegación, la barra de direcciones, un
menú, o que la página se cuelgue o muera; soltarlo no cuenta con el renderer.

No soportado (las API ausentes faltan de verdad, no son simulacros):
- Trusted Types: el texto que el analizador deja en un `<script>` se da por bueno aunque un script le añada nodos
  antes de que se cierre.
- Workers: anidados (`Worker` no existe dentro de un worker), `requestAnimationFrame` en workers y CSP propia del
  worker (hereda la de la página).
- Canvas: WebGL, `bitmaprenderer` y WebGPU (`getContext` devuelve null), `captureStream`, regiones de pulsación,
  `drawFocusIfNeeded` y `scrollPathIntoView` (no hacen nada), fuentes web en el texto del lienzo (solo las del sistema),
  `getTransform` devuelve un objeto con `a`..`f` (no hay `DOMMatrix`), `currentcolor` es negro, `alpha: false` solo
  pinta el fondo negro inicial, gama amplia y HDR, y no hay codificador WebP (se entrega PNG, como permite el estándar).
  `toDataURL`/`toBlob` con `image/jpeg` dan JPEG baseline 4:2:0 (calidad de 0 a 1, 0,92 por defecto, la
  transparencia sobre negro, como Chrome). Con `crossorigin` se da la imagen por limpia si cargó (el motor la pide con CORS).
- Custom elements: el parser no construye los elementos al crearlos, sino al empezar la siguiente tarea (sus hijos ya
  están analizados cuando corre el constructor); sin registros con ámbito, elementos asociados a formularios
  (`setFormValue`, validación) ni `:state()`.
- Shadow DOM: `delegatesFocus` y la navegación con tabulador no entran en las sombras; las `<link rel=stylesheet>` de un árbol
  de sombra no se cargan; `cloneNode` no copia las raíces de sombra `clonable`. Con varios elementos del mismo nombre, la ventana da el primero.
- Resource Timing (`rsm-webapi-perf`): entradas `resource` de `fetch()`, XHR, `<script src>`, imágenes, hojas
  (`link`), fuentes y archivos de `<use>`, también en los workers (con sus propios tiempos), con los tiempos y tamaños que
  da la red (opacos sin `Timing-Allow-Origin`, decidido en el navegador), anclados al reloj del documento y acotados entre
  su inicio y ahora; una imagen repetida da una entrada; el icono de la página no la tiene. Búfer de 250 con
  `setResourceTimingBufferSize`, `clearResourceTimings` y `resourcetimingbufferfull`. Aún sin entradas para los módulos
  ni los marcos, sin distinguir `css` de `img` en las imágenes de las hojas ni `@import` de `link`. `serverTiming`
  (`PerformanceServerTiming`), `contentType` y `contentEncoding` salen de las cabeceras que el navegador deja ver con
  las mismas condiciones que los tiempos; solo en las entradas que reciben tiempos de la red (`fetch()`, XHR, los
  recursos y la navegación).
- Planificación y avisos (`rsm-webapi-tasks`, en la ventana y en los workers, cada guion al usarlo):
  `scheduler.postTask` y `yield` con `TaskController`, `TaskSignal` y `TaskPriorityChangeEvent`; `user-blocking` va
  antes que las demás tareas, `user-visible` como ellas y `background` cuando no queda otra cosa. `yield()` hereda la
  prioridad y la señal de la tarea del planificador mientras no pase a otra tarea (tras un `await` de red o de un
  temporizador da `user-visible`, sin señal). `Observable`, `Subscriber` y `EventTarget.when`. `ReportingObserver` con
  los informes `csp-violation` (no hay de otro tipo: ni obsolescencias, ni intervenciones, ni `Integrity-Policy`, ni
  cabeceras `Reporting-Endpoints`). Los workers dedicados tienen `requestAnimationFrame`, a 60 por segundo.
  Sin `navigator.scheduling.isInputPending`.
- `IntersectionObserver` admite `rootMargin` y `scrollMargin`; no `delay`, `trackVisibility` ni `isVisible`.
- La entrada `navigation` da los tiempos, tamaños y protocolo de la petición del documento, `type` (también
  `reload` y `back_forward`) y `redirectCount` (0 si alguna redirección pasó por otro origen).
- `PerformanceObserver` (entrega en una tarea) con `element`, `event`, `first-input`, `largest-contentful-paint`,
  `layout-shift`, `longtask`, `mark`, `measure`, `navigation`, `paint`, `resource` y `visibility-state`;
  `performance.eventCounts` e `interactionCount`. Todo se mide: las tareas de más de 50 ms del hilo de la ventana; la
  pintura, de la lista de cada fotograma (`perfwatch.rs` del motor); los sucesos del usuario, hasta el paso de
  "actualizar el renderizado" que les sigue. Límites: `presentationTime` es `null`; la duración de un suceso no
  incluye lo que esperó en la cola del renderer antes de despacharse ni el pintado; en los saltos solo se siguen las
  cajas que pintan algo y no se cuenta lo transformado ni lo que está dentro de una caja desplazada; una
  `longtask` no dice de qué marco vino (`attribution` fija, como Chrome en la propia ventana). Sin
  `long-animation-frame`, `soft-navigation`, `interaction-contentful-paint`, `back-forward-cache`, `confidence`,
  `notRestoredReasons`, el perfilador (`Profiler`),
  `performance.measureUserAgentSpecificMemory` (no sabríamos medirlo sin inventar) ni entradas en los marcos de
  lo que pasa en otros.
- `document.fonts` enumera como conjunto las caras `@font-face`
  del documento (`size`, `forEach`, iteración, `has`), con su estado; las que solo tienen `local()` se quedan en `unloaded`
  (huella digital), pero con `local()` y `url()` juntos el estado sí deja ver si la fuente local está instalada, como en
  Chrome. `new FontFace(familia, 'url(...)', descriptores)` crea caras: `load()` las descarga y
  `document.fonts.add`/`delete`/`clear` las ponen o quitan de uso (las de las hojas no se pueden quitar). Los
  orígenes binarios (`ArrayBuffer`) no se cargan (la cara queda en `error`), `loaded` de una cara de script se
  resuelve mirando su estado cada 50 ms (como mucho un minuto; después, al volver a pedir el estado), no hay eventos `loading`/`loadingdone` por cara y como mucho hay 128 caras
  de script. `check` responde según haya terminado la carga y `document.fonts.load` no devuelve fuentes.
- Web Animations: `Element.animate()` (también sobre un `pseudoElement`), `Animation` (reproducir, pausar, cancelar,
  terminar, invertir, velocidad, tiempos, `finished`, eventos y retirada de las tapadas), `KeyframeEffect`,
  `document.timeline` y `getAnimations()`, que incluye las de CSS (`CSSAnimation`, `CSSTransition`; con `pause()`,
  `animation-play-state` deja de mandar). Falta la composición `add`/`accumulate`, `iterationStart` al pintar, otras
  líneas de tiempo y el estado pendiente (`pending` es siempre falso y `ready` ya está cumplida). En las de CSS, dos
  fotogramas en la misma posición con curvas distintas se dan como uno. El reloj lo lleva la página: `finish` llega con
  un temporizador y no con el fotograma.
- Pantalla completa: sin bloqueo del teclado (`navigator.keyboard.lock`, `keyboardLock`), sin elegir pantalla (`screen`),
  `navigationUI` se valida y no cambia nada, sin `:-webkit-full-screen-ancestor`, y no entran `<object>`/`<embed>` ni los
  documentos creados por script.
- Popover: `hint` se trata como `auto`; el ancestro de un popover es el popover abierto que lo
  contiene en el árbol o el de su botón (sin anclaje CSS ni `popovertarget` en marcos); no se devuelve el foco al cerrarlo
  ni se enfoca al abrirlo; `popoverTargetElement` guarda el `id` del elemento.
- `keepalive` y `sendBeacon`, como Chrome: 64 KiB de cuerpos en vuelo por documento entre los dos (`fetch` rechaza con
  `TypeError`, `sendBeacon` devuelve `false`); `sendBeacon` admite texto, `Blob`, búferes, `FormData` y
  `URLSearchParams` (no flujos) y con un tipo fuera de la lista segura de CORS pide permiso antes (preflight). Cómo
  siguen tras irse el documento: `rsmium.md`.
- `multipart/form-data` (`fetch`, XHR, `sendBeacon`, `Request`, `Response` y formularios) lleva los bytes de cada
  `Blob` y `File`, con `formdata`/`FormDataEvent`. El `formData` del evento `navigate` de la API de navegación solo
  lleva el nombre de cada archivo, y `Response.formData()` no lee `multipart`.
- Cuerpos de petición (`fetch`, XHR, formularios): hasta 256 MiB, con su `Content-Length`; uno mayor no se envía (un
  formulario lo avisa en la consola). El que pasa de 1 MiB llega al navegador en trozos, que lo guarda entero antes de
  pedir nada: entre todos los renderers 512 MiB, un sitio como mucho la mitad, y lo que no cabe espera su turno (a quien
  aparta sitio y pasa 30 s sin mandar mientras otro espera, se le corta). Un envío de formulario que aún sube lo
  sustituye otra navegación posterior. Una subida para la que el sistema no da memoria falla como una rechazada, sin
  afectar a las demás. Un service worker no recibe los cuerpos que no caben en su mensaje (64 MiB), ni aquellos para
  cuyas copias no hay memoria: esas peticiones van a la red.
- `XMLHttpRequest.upload`: `loadstart`, `progress` (lo que se va escribiendo en la red), `load`, `abort`, `error`,
  `timeout` y `loadend`, también en workers; con oyentes puestos antes de `send`, hacia otro origen pide permiso antes
  (preflight). Con la respuesta la subida se da por terminada, también si el servidor la cortó. `fetch` no tiene
  progreso de subida.
- `WebSocket`: sin WebSocket sobre HTTP/2 (RFC 8441), `WebSocketStream` ni `permessage-deflate` con contexto compartido; un
  mensaje recibido de más de 128 MiB hace fallar la conexión. La CSP `connect-src` (con
  `default-src`) se aplica en el renderer a `fetch`, XHR, `EventSource` (que entonces cierra sin reintentar),
  `sendBeacon`, `WebSocket` y los módulos JSON, con `securitypolicyviolation`. Cada redirección la comprueba el
  navegador antes de conectar con su destino, con las políticas de las cabeceras y las del renderer (las de
  `<meta>`), también en `no-cors`, en las balizas y en las `keepalive` de un documento retirado; el aviso solo lleva
  el origen del destino. Un worker de red se rige por la CSP de la respuesta de su script y los de
  `blob:` y `data:` heredan la de la página. El navegador vuelve a comprobar la `connect-src` de cada WebSocket con las
  cabeceras de quien lo abre (documento, worker, `SharedWorker` o service worker), no con lo que diga el renderer; las
  políticas de `<meta>` solo las aplica el renderer. `EventSource`: sin
  reintento tras un 5xx (como la especificación: cualquier respuesta que no sea 200 `text/event-stream` cierra),
  `window.stop()` no lo cierra y sus eventos no se crean en el reino de la ventana que lo contiene si es de un marco.
- `BroadcastChannel` y Web Locks (`navigator.locks`, solo en contextos seguros) existen en la ventana y en los workers
  dedicados, con el ambito de `localStorage` (perfil, particion y origen) que pone el navegador. Limites: 1 000 canales
  por documento o worker, nombres de 1 024 bytes, mensajes de 128 MiB, 16 MiB sin consumir por receptor y 64 MiB por
  proceso, y 4 096 mensajes sin consumir por receptor y 16 384 por proceso aunque esten vacios (lo que pasa espera en
  el navegador, en orden, y con mas de 64 MiB de un remitente esperando se para su envio); 64 clientes por documento y 4 096 clientes, canales y locks por proceso (mas alla, el
  canal no oye y el lock falla con `UnknownError`). `query()` contesta hasta 256 KiB, con 2 respuestas sin leer por
  cliente y 16 por proceso; las demas esperan turno (256 por cliente). Los workers anidados no los tienen todavia.
  web-platform-tests en el arnes de rsm-webapi (una sola ventana, con un reparto local de prueba): `web-locks` 74 de
  101 subpruebas y `webmessaging/broadcastchannel` 21 de 58; lo que falta necesita marcos, `SharedWorker`, service
  workers o varias ventanas, que ese arnes no tiene. El reparto entre pestanas se prueba con procesos reales en
  `crates/browser/tests/coord.rs`.
- `SharedWorker`, service workers, Cache API e IndexedDB tienen su propia sección o archivo.
- WebGL, WebRTC, notificaciones y geolocalización.
- Portapapeles: `navigator.clipboard` (`readText`, `writeText`, `read`, `write`) y `ClipboardItem` con `text/plain`,
  `text/html` e `image/png`, y los eventos `copy`, `cut` y `paste` de Copiar, Cortar y Pegar y de `execCommand`. Leer
  pregunta al usuario; escribir pide una pulsación de los últimos 5 s. Faltan: formatos `web ` (se rechazan), más de un
  `ClipboardItem` por escritura, `read({unsanitized})`, `onclipboardchange` y SVG. Copiar una selección de la página con el
  teclado escribe texto y HTML (etiquetas de formato y enlaces, sin estilos calculados; el texto oculto no se copia;
  entre bloques va un salto, tras cada `<p>` una línea en blanco y en las tablas un tabulador entre celdas, como Chrome; `getSelection().toString()` cuenta los
  `<br>` pero no los saltos entre bloques);
  `execCommand('copy')` escribe solo texto. La página recibe `keydown`/`keyup` de Ctrl+C, X, V, A, Z e Y y puede
  cancelarlos; los atajos del navegador no le llegan. Una escritura cuyos datos tardan más de 5 s en resolverse falla.
- `execCommand` y `queryCommand*`: `copy`, `cut`, `selectAll`, `unselect`, `delete`, `forwardDelete`, `insertText`,
  `insertHTML`, `insertImage`, `insertLineBreak`, `insertParagraph`, `insertHorizontalRule`, `insertOrderedList`,
  `insertUnorderedList`, `formatBlock`, `bold`, `italic`, `underline`, `strikeThrough`, `superscript`, `subscript`,
  `createLink`, `unlink`, `removeFormat`, `indent`, `outdent`, `foreColor`, `backColor`, `hiliteColor`, `fontName`, `fontSize`, `justify*`,
  `styleWithCSS`, `useCSS` y `defaultParagraphSeparator`. Los resultados siguen a Chrome en los casos corrientes, no en
  todos los del conjunto `editing` de web-platform-tests. `undo` y `redo` deshacen en los `contenteditable` lo que hizo
  el usuario o `execCommand`, no lo que un script cambió en el DOM ni lo escrito con `execCommand` en un campo de texto.
  No está `paste` (devuelve `false`). Como en Chrome, no existen `heading`, `increaseFontSize`, `decreaseFontSize`,
  `insertBrOnReturn`, `insertButton` y demás controles. Los espacios que dejarían de verse se escriben como espacios
  de no separación, un tabulador va en un `<span style="white-space:pre">`, y al juntar bloques o borrar se van los
  blancos de los extremos y los elementos que quedan vacíos, como en Chrome. Difiere: al juntar bloques con estilos
  distintos no se envuelve lo movido en un `<span>` que conserve el suyo, e `insertHTML` no recorta los espacios del
  fragmento como Chrome.
- Los scripts internos (`editing.js`, portapapeles, `DataTransfer`, almacenamiento, bloqueos) no llaman a nada que la
  página pueda cambiar: toman las funciones de fábrica al crear la ventana, y las órdenes de edición corren en un realm
  propio. Las listas internas y las animaciones (también las de sombras cerradas) no pasan por los iteradores, `Set` ni
  `WeakMap` de la página, y los eventos de confianza que piden los scripts solo van a sus propios objetos. `streams.js`
  aún busca otros métodos al usarlos: se pueden interceptar, sin dar datos que la página no tenga. Cada script interno
  está en `pruebas/guiones.txt` con su prueba de trampas o el motivo de no tenerla, y `cargo x comprobar` lo exige.
- Escribir en `contenteditable` y `designMode` (también `plaintext-only`): texto, Intro, Mayús+Intro, borrar (con Ctrl,
  la palabra), deshacer y rehacer, Ctrl+B/I/U, composición con IME y pegar y cortar (el HTML pegado se limpia de lo que
  se ejecuta), con `beforeinput`/`input`, `inputType` y `getTargetRanges()` como Chrome. La selección de `getSelection()`
  es la que se ve: cursor, ratón y flechas, con `selectionchange` y `selectstart`; en los campos de texto va al paso de
  `selectionStart`/`selectionEnd`. También dentro de un árbol de sombra, y como en Chrome desde fuera no se ve dentro:
  `document.getSelection()` apunta al anfitrión (con el texto y el `type` de verdad), `shadowRoot.getSelection()` enseña
  lo de dentro, `getComposedRanges({shadowRoots})` solo entra en las raíces que se le pasan, `getTargetRanges()` va vacío
  y `relatedTarget` se redirige. Difiere de Chrome: nodos de dentro puestos por un script con `document.getSelection()` no
  se devuelven y mover el `Range` redirigido no mueve la selección. No está: arrastrar el texto seleccionado; escribir con JavaScript
  desactivado; el texto bidireccional (el cursor va en orden lógico); en texto girado o inclinado el cursor se pinta
  vertical (con `translate` y `scale`, cursor y pulsación van donde se ve). El deshacer propio es uno por documento y guarda 100 pasos.
- Documento y globales de otras ventanas (ver Marcos, en rsmium).
- Interfaces de SVG: existen las de cada elemento (`SVGPathElement`, `SVGRectElement`, `SVGTextElement`...), con su
  herencia. Están `getBBox` (con el texto, `use` de la misma página e `<image>`; sin las opciones de relleno, trazo o recorte),
  `getCTM` y `getScreenCTM`, `getTotalLength` y `getPointAtLength` (las curvas se miden sobre una poligonal: diferencias
  por debajo de la milésima), las medidas de `SVGTextContentElement` (`getNumberOfChars`, `getComputedTextLength`,
  `getSubStringLength`, posiciones, caja y giro de cada carácter, `getCharNumAtPosition`) y los valores animables:
  longitudes, números, enumeraciones, sus listas, transformaciones y `href`, con `animVal` igual a `baseVal` (no hay
  animaciones de SVG). Las matrices y puntos son `DOMMatrix`, `DOMPoint` y `DOMRect`. Faltan `selectSubString`,
  `points`, `orientType` y `orientAngle` de los marcadores, `isPointInFill`, `isPointInStroke` y las medidas de `textPath`.
- `DataTransfer` para los objetos que crea un script (`new DataTransfer()`) y los de los eventos del portapapeles: no hay
  arrastrar y soltar (tampoco `dragstart` del usuario), y `setDragImage` no hace nada.
- XHR síncrono en la ventana (lanza `InvalidAccessError`: bloquearía la página). En los workers sí: bloquea solo su hilo,
  como mucho 60 s o su `timeout`, sin `loadstart` ni `progress`; un fallo de red lanza `NetworkError`.
- El constructor y el prototipo de las interfaces nativas se crean la primera vez que algo los usa (la página, un guion
  interno o el propio navegador al crear un objeto suyo), no al abrir el documento; lo que un guion ve es lo mismo.
- Las interfaces escritas en JavaScript o con miembros puestos a mano toman la forma de WebIDL al terminar de instalar
  la ventana (`webapi/src/idl.rs`), con los `length` de la IDL. Faltan los setters de `FontFace`, `NodeRange` y que
  `Screen` sea un `EventTarget`.
- `console`, los iteradores de las colecciones, `@@unscopables` y lo que solo hay en contexto seguro se ponen en
  `webapi/src/compat/shape.rs`, sin construir nada al abrir la ventana: cada cosa al construirse su interfaz
  (`Runtime::when_built`) y `console` al leerse. `console.context()` comparte contadores y relojes con `console`;
  `timeStamp`, `profile` y `profileEnd` no hacen nada (como en Chrome sin herramientas de desarrollo) y no está
  `memory`. En un contexto no seguro siguen de más `AudioWorklet`, `audioWorklet`, `sinkId`, `setSinkId` y
  `onsinkchange`.
- La CSP no restringe `eval`. `innerText` sigue los estilos computados (no el layout): no corta por dónde caen las
  líneas ni conoce el orden visual de `thead` y `tfoot`.
- Límites: 2 millones de nodos por ventana y 4 096 niveles de profundidad al insertar desde scripts.

## Archivos del equipo (`<input type=file>`)

- El selector solo se abre con una pulsacion reciente (que se gasta), en la pestana a la vista y de uno en uno; el
  titulo dice que sitio pide. `accept`, `multiple`, `webkitdirectory` (con pregunta antes de dar la carpeta),
  `showPicker()`, eventos `input`/`change`/`cancel`, `input.files` (tambien asignable), `FileList`,
  `webkitRelativePath`, `required`, `FormData` y el nombre o el numero de archivos en el campo. `DataTransfer.files`
  es un `FileList` que se puede poner en un campo.
- La pagina no conoce rutas: de cada archivo tiene un permiso del navegador, ligado a su documento. Lee por trozos
  sin bloquear (`text`, `arrayBuffer`, `stream`, `FileReader`); esperan `FileReaderSync`, el XHR sincrono, resolver
  un `blob:`, `createImageBitmap`, `WebSocket.send` y clonar a otro proceso o a IndexedDB. Un archivo que cambio
  despues de elegirlo da `NotReadableError` y no se envia.
- Al enviar, el navegador junta en memoria los cuerpos de hasta 63 MiB (lo que puede ver un service worker),
  contados en el presupuesto de subidas (512 MiB en total, la mitad por sitio) hasta que la red los suelta. Los
  mayores, sin limite de tamano, se leen del disco mientras salen, con 1 MiB en memoria por envio; un service worker
  no los ve. `Content-Length` se fija al empezar: si un archivo cambia o desaparece a mitad, la peticion falla. Cada
  repeticion (307/308, conexion reutilizada) lo vuelve a leer.
- Las lecturas empezadas y sin salir hacia un renderer no pasan de 16 MiB: las demas esperan.
- Un archivo pasado a otra ventana o marco (`postMessage`, IndexedDB) deja de poder leerse cuando se va el documento
  que lo eligio; Chrome lo conserva.
- Faltan: arrastrar desde el Explorador, el selector sin JavaScript, y las API de abrir y guardar
  (`showOpenFilePicker` y compania), `navigator.share` y `window.print`.

## Cámara y micrófono

`navigator.mediaDevices` (`rsm-webapi-capture`) con `enumerateDevices()` y `devicechange`, `MediaDeviceInfo` e
`InputDeviceInfo`; `Permissions-Policy` `camera` y `microphone`; `permissions.query` de cámara, micrófono,
ubicación, notificaciones y portapapeles con el estado de ahora y `change`. La lista se filtra en el navegador
(`rsm-capture`): sin permiso, una entrada en blanco por clase presente, como en Chrome. La lee el proceso de
captura (`rsm-captureproc`), sin que el navegador la espere y de una en una; si el proceso muere o no contesta, la
respuesta es una lista vacía.

`getUserMedia({audio})`, `getSupportedConstraints`, `MediaStream`, `MediaStreamTrack` y `OverconstrainedError`, por
ahora **solo en el modo de prueba** (micrófono de mentira). Orden fijo: permiso, indicador a la vista (punto rojo en la
pestaña y botón en la barra, con «Dejar de usar el micrófono» y «Bloquear en este sitio») y solo entonces el
dispositivo; si el indicador no se puede pintar (ventana minimizada o a pantalla completa) no se abre. Lo contestado a
la pregunta vale para ese documento y no se guarda; solo «Bloquear» desde el indicador se recuerda. De las
restricciones solo se aplica `deviceId`.

Todavía no: vídeo, `getDisplayMedia` (compartir pantalla no está aprobado), las demás restricciones de audio (no hay
cancelación de eco, supresión de ruido ni ganancia automática, y `getSettings` lo dice), Web Audio
(`createMediaStreamSource`), `MediaRecorder` ni reproducir un flujo en `<audio>`. Fuera del modo de prueba no se ofrece `navigator.mediaDevices`: la enumeración del sistema
(`rsm_sys::capture`, desde el proceso de captura) está escrita y falta comprobar, con el usuario delante, que su
AppContainer la permita. Por comprobar ahí: nombres
y entradas `default`/`communications` de Chrome en Windows, agrupación (`groupId`) de micrófono y cámara de un mismo
aparato y el aviso de cambios. Capturar de un micrófono real no está escrito. Con permiso, `getCapabilities()` solo dice `deviceId` y `groupId` (Chrome da además los
márgenes de audio y vídeo).
