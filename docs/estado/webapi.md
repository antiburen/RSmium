# webapi

**Resumen:** API web para scripts y módulos (grafos, mapas de importación, `import()`): DOM, Shadow DOM, custom elements, eventos, bucle de eventos, CSSOM, fetch, XHR, formularios y almacenamiento.

Conformidad medida con web-platform-tests (`dom`, `html/dom` y `domparsing`): 64 786 de 73 544 subpruebas (88,1 %).
La cifra la domina `html/dom`, casi todo reflexión de atributos (95,6 %); sin ese directorio es el 49,7 %.
El arnés solo termina en 722 de 1 302 archivos, sobre todo por la falta de iframes.

Custom elements y Shadow DOM, medidos con web-platform-tests (`custom-elements`, `shadow-dom` y `dom`), antes y después
de incorporarlos: `custom-elements` del 0,4 % al 70,2 % (3 169 de 4 514 subpruebas), `shadow-dom` del 2,7 % al 34 % (366 de 1 078) y `dom`
del 61,4 % al 62,1 %. Lo que falta en `shadow-dom` es sobre todo foco, `relatedTarget` y propuestas aún en borrador.

Contra la huella digital: `navigator` y `screen` dan valores genéricos y redondeados, `performance.now` tiene
0,1 ms de resolución, `visualViewport` repite `innerWidth`/`innerHeight` con escala 1, `document.fonts` no enumera
fuentes y no existen `deviceMemory`, `connection`, `getBattery` ni `userAgentData`.

Lo que Chrome expone y una página puede leer, con sus valores y lo que revela de quien navega (el modo antihuella
opcional, que vendrá más adelante, podrá recortarlo; por defecto se comporta como Chrome):

- `performance.memory` (`MemoryInfo`, sin global, como Chrome): el heap de JS de la página redondeado a los 100 cubos
  de Blink (de 10 MB a 4 GB), con el límite fijo de V8 en 64 bits (3 760 000 000 tras redondear) y la lectura guardada
  20 minutos por hilo. Revela poco: un tamaño grueso del heap de la propia página, nada del equipo ni de otras pestañas.
- `Notification`: `permission` es `"default"` (`"denied"` sin contexto seguro o en un marco, sin preguntar);
  `requestPermission()` pregunta en la propia pestaña, con la interfaz del navegador y nunca con un diálogo del
  sistema, una sola vez aunque se llame muchas, y la respuesta se recuerda para el origen (no en incógnito). Revela la
  decisión del usuario para ese origen, como en Chrome. `new Notification()` valida como Chrome y lanza `error`: aún no
  se muestran notificaciones. Pendiente: que `permission` refleje al cargar la decisión ya guardada (hoy da
  `"default"` y `requestPermission()` la devuelve sin preguntar).
- `chrome.loadTimes()`, `chrome.csi()` y `chrome.app` (solo con `window.chrome`): formas y valores fijos de Chrome
  (`navigationType` `"Other"`, `tran` 15, `connectionInfo` `"http/1.1"`, `app` no instalada); los instantes salen
  de la misma línea de tiempo que `performance.timing`, así que no revelan nada nuevo.
- `screenX`/`screenY`, `outerWidth`/`outerHeight`: la posición y el tamaño reales de la ventana del navegador en px
  CSS, ya en el primer script de una pestaña nueva (antes valían los del viewport hasta el primer pintado). Revelan
  dónde está la ventana y, con `screen`, algo de la disposición de los monitores, igual que en Chrome.

Custom elements: definición, mejora (también de los elementos del parser), reacciones con su pila de colas y la cola de
respaldo, elementos personalizados integrados (`is`), `:defined`, `disabledFeatures` y `ElementInternals` con
`shadowRoot` y `states`. Shadow DOM: `attachShadow`, slots con asignación por nombre y manual, `slotchange`,
`composedPath` y redirección de eventos, `getRootNode({composed})`, hojas construidas (`new CSSStyleSheet`,
`replace`) y `adoptedStyleSheets`. Los elementos con `id` (y los `embed`, `form`, `img` y `object` con `name`) son
propiedades de la ventana, por detrás de los globales reales.

`document.all` es un `HTMLAllCollection` vivo que emula `undefined` (`typeof` da `"undefined"`, es falso y `== null`), como en
los navegadores; el saneador de plantillas de Polymer de YouTube lo usa de centinela. No se puede llamar (`document.all(0)`).

Módulos: se descargan en paralelo con CORS, cada uno pasa por la CSP y por `integrity` (atributo o mapa de importación), y
los que fallan por la red se pueden reintentar. Límites por página: 10 000 módulos, 1 000 niveles, 32 MiB por módulo y
128 MiB en total. No admiten CSS (`type: "css"`) y la CSP no se vuelve a comprobar tras una redirección.

Workers dedicados (`new Worker(url, {type, name, credentials})`, clásicos y de módulo, desde URL del mismo origen,
`blob:` y `data:`): cada uno con su `Runtime`, su hilo (4 MiB de pila, comprobado en el sandbox real), su bucle de eventos,
64 MiB de heap y 60 s por tarea. Dentro hay `self`, `WorkerGlobalScope`, `WorkerNavigator` (los mismos valores genéricos
que la ventana, con `mediaCapabilities`), `WorkerLocation`, `importScripts`, `fetch`, XHR, temporizadores, `crypto`, `performance`, `Blob`, `URL`,
`TextEncoder`... (las mismas clases de la ventana, sin las del documento). Toda su red pasa por el `Host` de la página.
Mensajes con clonado estructurado entre hilos y transferencia de `ArrayBuffer` (sin copia) y `MessagePort` (también entre
dos workers); errores sin capturar llegan al `Worker` como `ErrorEvent`; `terminate()` corta también un bucle infinito o
una espera de red (y aborta sus peticiones); CSP `worker-src` (con `child-src`, `script-src` y `default-src` de respaldo).
Límites por página: 16 workers vivos y 1 GiB de heap entre todos (los que pasan del límite reciben `error`); colas de
mensajes de 64 MiB o 65 536 mensajes por sentido (el worker espera; la página descarta con aviso). Medido: 8 workers
arrancan y responden en 13 ms; cada uno parte de unos 2 MiB de heap. Un `Worker` que nadie escucha ni alcanza se termina
al recogerlo el GC; los mensajes que esperaban en un puerto viajan con él al transferirlo. web-platform-tests de `workers`
(a través del motor, sin los manejadores en Python del servidor de WPT): 519 de 963 subpruebas (53,9 %); lo que falta es
sobre todo `SharedWorker`, workers anidados y pruebas que necesitan esos manejadores.

WebSocket (`WebSocket`, `CloseEvent`; ventana y workers): estados, `open`/`message`/`error`/`close`, `binaryType`
(`blob` y `arraybuffer`), `bufferedAmount` (baja cuando el navegador confirma que salieron los bytes), `protocol`,
`extensions`, `close(code, reason)` con sus excepciones y CSP `connect-src` (con `default-src`; `ws:` se compara como `http:`
y `wss:` como `https:`). La conexión la abre solo el navegador (`rsm-host`, `network/sockets.rs`): el renderer pide abrir, enviar, cerrar
y cortar por IPC, y el navegador valida origen, sitio de nivel superior, contenido mixto (`ws:` desde `https:` lanza
`SecurityError`), red local, cookies y límites: 128 conexiones por página, 128 por sitio de nivel superior, 64 por origen y 255 por perfil (como Chrome, que las cuenta por contexto de red; incógnito aparte), ritmo de envío, colas acotadas en
bytes y mensajes de hasta 4 MiB por la IPC (uno mayor hace fallar la conexión); al navegar o cerrar una pestaña se cortan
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
  `contentWindow.eval` de un iframe (`Cannot read properties of null (reading "eval")`), que necesita iframes con documento.

Flujos: `ReadableStream` (sin flujos de bytes ni lectores BYOB), `WritableStream`, `TransformStream`,
`TextDecoderStream`, `TextEncoderStream`, `pipeTo` (con `signal` y `prevent*`), `pipeThrough` y `tee`. La
contrapresión es mínima: cada escritura espera a la anterior, `ready` no espera y no se usan las estrategias de cola.
El cuerpo de `Response` y `Request` sigue el estándar: mirar `body` no lo gasta (`bodyUsed` solo cambia al leer o cancelar el
flujo), `clone()` lo bifurca y `text()`, `json()`... lo leen entero aunque la página ya tomara `body`. YouTube clona así la
respuesta de `get_watch`; antes fallaba y la página del vídeo salía como «Conéctate a Internet».

No soportado (las API ausentes faltan de verdad, no son simulacros):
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
  (`setFormValue`, validación), reflejo ARIA de `ElementInternals` ni `:state()`.
- Shadow DOM: `delegatesFocus` y la navegación con tabulador no entran en las sombras; `elementFromPoint` y
  `relatedTarget` no se redirigen; las `<link rel=stylesheet>` de un árbol de sombra no se cargan; no se clonan ni
  serializan raíces de sombra (`clonable`, `getHTML`). Con varios elementos del mismo nombre, la ventana da el primero.
- Resource Timing (`rsm-webapi-perf`): entradas `resource` de `fetch()`, XHR, `<script src>`, imágenes, hojas
  (`link`), fuentes y archivos de `<use>`, también en los workers (con sus propios tiempos), con los tiempos y tamaños que
  da la red (opacos sin `Timing-Allow-Origin`, decidido en el navegador), anclados al reloj del documento y acotados entre
  su inicio y ahora; una imagen repetida da una entrada; el icono de la página no la tiene. Búfer de 250 con
  `setResourceTimingBufferSize`, `clearResourceTimings` y `resourcetimingbufferfull`. Aún sin entradas para los módulos
  ni los marcos, sin distinguir `css` de `img` en las imágenes de las hojas ni `@import` de `link`, y sin `serverTiming`. `PerformanceObserver`
  no conoce `paint`, y los tiempos de la navegación son los del cambio de `readyState`; los de red de su petición
  (`fetchStart`, `requestStart`...) y los tamaños valen 0. `document.fonts.check` responde según haya terminado la carga y
  `load` no devuelve fuentes; no existe `FontFace`.
- Web Animations: `Element.animate()`, `Animation` (reproducir, pausar, cancelar, terminar, invertir, velocidad, tiempos,
  `finished`, eventos y retirada de las tapadas), `KeyframeEffect`, `document.timeline` y `getAnimations()`. Falta la
  composición `add`/`accumulate`, `iterationStart` al pintar, otras líneas de tiempo y que `getAnimations()` incluya las de
  CSS. El reloj lo lleva la página: `finish` llega con un temporizador y no con el fotograma.
- API de pantalla completa. Popover: `hint` se trata como `auto`; el ancestro de un popover es el popover abierto que lo
  contiene en el árbol o el de su botón (sin anclaje CSS ni `popovertarget` en marcos); no se devuelve el foco al cerrarlo
  ni se enfoca al abrirlo; `popoverTargetElement` guarda el `id` del elemento.
- `WebSocket`: sin WebSocket sobre HTTP/2 (RFC 8441), `WebSocketStream` ni `permessage-deflate` con contexto compartido; un
  mensaje de más de 4 MiB, enviado o recibido, hace fallar la conexión (límite de la IPC). La CSP `connect-src` (con
  `default-src`) se aplica en el renderer a `fetch`, XHR, `EventSource` (que entonces cierra sin reintentar),
  `sendBeacon`, `WebSocket` y los módulos JSON, con `securitypolicyviolation`. Cada redirección la comprueba el
  navegador antes de conectar con su destino, con las políticas de las cabeceras y las del renderer (las de
  `<meta>`), también en `no-cors`, en las balizas y en las `keepalive` de un documento retirado; el aviso solo lleva
  el origen del destino. Pendiente: la CSP propia del script de un worker (CSP3: los de red usan la de su
  respuesta, los de `blob:` y `data:` heredan); hoy heredan la de la página, que es más estricto. `EventSource`: sin
  reintento tras un 5xx (como la especificación: cualquier respuesta que no sea 200 `text/event-stream` cierra),
  `window.stop()` no lo cierra y sus eventos no se crean en el reino de la ventana que lo contiene si es de un marco.
- `SharedWorker`, service workers y la Cache API (`caches`, `Cache`: faltan de verdad). IndexedDB tiene su propia sección.
- WebGL, WebRTC, notificaciones, geolocalización y portapapeles asíncrono.
- Documento y globales de otras ventanas (ver Marcos, en rsmium); `document.write` fuera del análisis.
- Interfaces de SVG: existen las de cada elemento (`SVGPathElement`, `SVGRectElement`, `SVGTextElement`...), con su
  herencia. De sus miembros propios están `getBBox` (sin el texto, que da caja vacía, ni `use` o `<image>`),
  `getTotalLength` y `getPointAtLength` (las curvas se miden sobre una poligonal: diferencias por debajo de la milésima) y
  `viewBox` (`animVal` igual a `baseVal`, no hay animaciones de SVG). `getPointAtLength` devuelve un `DOMPoint`. Faltan los
  demás (`x.baseVal`, `getCTM`, `getScreenCTM`, `isPointInFill`...).
- `DataTransfer` solo para los objetos que crea un script (`new DataTransfer()`): no hay arrastrar y soltar ni portapapeles
  que los llenen, y `setDragImage` no hace nada.
- XHR síncrono en la ventana (lanza `InvalidAccessError`: bloquearía la página). En los workers sí: bloquea solo su hilo,
  como mucho 60 s o su `timeout`, sin `loadstart` ni `progress`; un fallo de red lanza `NetworkError`.
- `CSS.supports` solo entiende declaraciones con `not`, `and` y `or` (no `selector()`).
- La CSP no restringe `eval`. `innerText` es una aproximación sin layout.
- Límites: 2 millones de nodos por ventana y 4 096 niveles de profundidad al insertar desde scripts.
