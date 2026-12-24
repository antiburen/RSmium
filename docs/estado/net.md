# net

**Resumen:** HTTP/1.1 y HTTP/2 sobre TLS, cookies, caché, HSTS, CORS y políticas de privacidad.

Probado con servidores locales hostiles (cabeceras infinitas, bombas de compresión, HTTP/2 malformado).

Conexiones que ya no sirven, como Chrome: una HTTP/2 callada 10 s recibe un PING antes de la petición siguiente y, si no
contesta ni manda nada en 10 s, se cierra; lo que no sirvió se repite en otra, sea cual sea su método, hasta dos veces:
tras el PING sin contestar, GOAWAY por encima del último atendido o `REFUSED_STREAM`, y si una conexión reutilizada se
cierra o se corta (o contesta 408 en HTTP/1.1) sin haber mandado nada de la respuesta.

Protección de red local (como Private Network Access): una petición no llega a una IP más privada que la del documento
que la pide (pública, privada, loopback), comprobada sobre la IP ya resuelta. El espacio del documento es el de su
servidor; una respuesta de la caché conserva el que tenía (también en disco); `data:` y `about:blank` heredan el de quien
los crea, y sin espacio conocido (escritos por el usuario, `file:`) cuentan como públicos. **Con proxy no hay protección de
red local**: la IP que se ve es la del proxy.

`preconnect` y `dns-prefetch` (`<link>` y cabecera `Link` del documento) abren DNS, TCP y TLS sin enviar peticiones, con
las reglas de una petición (partición, HSTS, contenido mixto, red local), solo para lo que pide la página y con tope por
documento (8 conexiones y 16 nombres). Como en Chrome, la CSP no los limita. Van en hilos propios (6 a la vez por cliente,
sin cola; no se hacen con los hilos de peticiones casi llenos), con plazo de 10 s, y se cortan al irse el documento.
Como en Chrome, las conexiones con credenciales y sin ellas no se comparten (tampoco la del preflight), y un
`preconnect` con `crossorigin` prepara la de las peticiones sin credenciales.

Resource Timing (`timing.rs`): cada respuesta lleva sus tiempos (DNS, conexión, TLS, petición, primer byte, redirecciones)
y el fin lleva los tamaños (`transferSize` = cuerpo codificado + 300, la constante del estándar; 0 si vino de la caché).
`Timing-Allow-Origin` se comprueba en cada salto contra el origen de quien pide: si falla, o la respuesta es opaca o la
bloqueó ORB, todo sale opaco desde aquí (solo inicio y fin, tamaños a 0). Al renderer llegan en décimas de milisegundo.

WebSocket (RFC 6455, `ws:` y `wss:`; `ws.rs` y `wsframe.rs`): un hilo por conexión, sobre HTTP/1.1 (ALPN `http/1.1`, sin
proxy HTTP/2). Apretón de manos con `Sec-WebSocket-Key` aleatoria de CNG y comprobación de `Accept` (SHA-1 de CNG),
subprotocolos (el servidor solo puede elegir uno pedido), tramas de texto y binarias con fragmentación (los mensajes
salientes de más de 256 KiB van en fragmentos, leyendo entre uno y otro para no bloquearse con un eco), ping/pong, cierre
con código y motivo (códigos de cierre y UTF-8 validados), enmascarado de todas las tramas del cliente con máscara nueva
por trama, UTF-8 estricto en los textos y `permessage-deflate` con la oferta de Chrome (`permessage-deflate;
client_max_window_bits`): el servidor puede comprimir con contexto compartido entre mensajes (un solo flujo DEFLATE por
conexión, cada mensaje acotado por separado) o sin él, y elegir `server_max_window_bits` y `client_max_window_bits`; el
cliente nunca comprime lo que envía. Si el servidor cierra el flujo con un bloque final, el siguiente mensaje empieza otro
sin la ventana anterior (no se ha visto en la práctica). Los parámetros entre comillas deben cerrarlas, y uno repetido es un fallo, como en Chrome. Mismas políticas que `fetch`: contenido mixto, puertos vetados,
HSTS, protección de red local sobre la IP resuelta, cookies con sus reglas de terceros (también se guardan las de
`Set-Cookie` del 101) y `ws:` solo hacia loopback o hosts que el usuario autorizó. Límites: 128 MiB por mensaje recibido
(ya descomprimido: tope contra bombas) y por trama (la longitud declarada se compara antes de reservar nada), 512 MiB
recibidos y sin entregar entre todas las conexiones del cliente (pasado eso, la que está a medias de más de 1 MiB falla),
16 MiB en cola de
salida y de entrada (con la de entrada llena se deja de leer del socket), 512 conexiones, 30 s para una trama a medias,
5 s de espera del cierre y plazos de DNS, conexión y respuesta de `Config`. Probado contra un servidor local propio con
tramas hostiles (enmascaradas, reservadas, longitudes absurdas, UTF-8 inválido, cierre inválido, bomba de descompresión).

El intermediario de `rsm-host` junta los trozos del cuerpo que llegan seguidos antes de mandarlos al renderer: hasta
256 KB o lo que llegue en 4 ms. El primer trozo, y el que llega tras una pausa, sale enseguida, así que una respuesta que
llega poco a poco (eventos del servidor) no espera más que eso; lo juntado sale antes del fin o de un error, y la contrapresión del
canal es la de siempre.

Plazos: ninguna petición tiene plazo total (`total_timeout` queda para quien lo pida, como `keepalive`); Chrome tampoco
corta una respuesta que no llega ni un cuerpo parado (comprobado hasta 35 minutos). Toda conexión (directa, por proxy y
WebSocket) lleva el keepalive de TCP de Chrome (45 s de espera y 45 s entre sondeos, `rsm_sys::net`): con los 10 sondeos
de Windows, una conexión muerta se descubre a los 8 minutos de su último byte, y si era reutilizada y no había llegado nada
de la respuesta la petición se repite en otra, como en Chrome (en HTTP/2, además, un `PING` antes de reutilizar una conexión
callada). Si el servidor sigue vivo y no contesta, esperar la cabecera o bytes del cuerpo se abandona a la hora. La
apertura de un WebSocket, a los 240 s; una escritura atascada, a los 60 s. Una petición en espera ocupa su hilo: hasta 256, y como mucho 8 descargas a la vez. Los
subrecursos de una pestaña (marcos incluidos) no pasan de la mitad de esos hilos, y entre todas las pestañas dejan 16 para los
documentos; lo que no cabe espera sin haberse enviado. Cada documento tiene como mucho 192 en curso (`MAX_FETCHES`). Lo que
espera (plaza de un host en HTTP/1.1, o hilo de su pestaña) sale por urgencia (documentos, hojas y fuentes; scripts y
`fetch`; imágenes y medios) y, a igual urgencia, en el orden en que se pidió. Chrome afina más (sube las imágenes
visibles y baja los scripts `async`/`defer`); aquí no.

Quien no lee una respuesta deja de recibirla: el socket (HTTP/1.1) o la ventana de su flujo (HTTP/2) se llenan.
En HTTP/2 cada flujo se anuncia con 1 MiB y la conexión abre 15 MiB: como en Chrome, las ventanas de los flujos suman
más que la de la conexión. La de la conexión se devuelve mientras ella más lo sin leer quepan en 32 MiB, así que hasta
17 MiB de cuerpos parados no quitan nada a los demás, y lo guardado por conexión no pasa de 32 MiB. El coste: con unos
32 cuerpos de más de 1 MiB parados a la vez en una conexión, los demás esperan hasta que se lean o se cierren.

ORB (Opaque Response Blocking, `rsm_net::orb`, aplicado por el intermediario de `rsm-host` en la ruta de los renderers):
una respuesta opaca solo llega a un renderer si puede ser un script, una hoja de estilo o una imagen. Se decide con la
cabecera (JavaScript, CSS y SVG pasan; la lista que nunca se olfatea, audio, video, todo 206, codificaciones de contenido
desconocidas y, con `nosniff`, HTML, JSON, XML y `text/plain` se bloquean) y, si no basta, olfateando como mucho 1024
bytes del cuerpo ya descomprimido, acumulados entre trozos: hasta decidir no se envia ni la cabecera. Se bloquean
UTF-16/32, audio y video, lo que empieza por `<` en cualquier tipo, cualquier valor JSON o `/*-secure-` en JSON, un objeto
JSON (con blancos y escapes) o un prefijo anti-XSSI (con blancos) en cualquier tipo, los binarios declarados como HTML,
JSON, XML o texto y lo indeciso en esos tipos; las imagenes pasan (con firma fuerte si el tipo dice HTML, JSON, XML o
texto; BMP validado; AVIF, HEIC y JPEG XL reconocidos). Sin tipo MIME tambien se olfatea. El destino de la peticion no
interviene. Lo bloqueado llega con la cabecera opaca (`application/octet-stream`) y el cuerpo vacio; el cuerpo de una
respuesta opaca no lo lee ningun script, asi que en `fetch()` es indistinguible de una vacia.
Los medios opacos (`<video>`/`<audio>` de otro origen sin CORS) van por la descarga de medios del navegador, no por
esta ruta: se decodifican solo si sus primeros bytes (en el byte 0) son audio o video; los rangos siguientes van a la
URL final de la primera respuesta, sin seguir redirecciones y con su validador (`If-Range`; si el recurso cambio, se
corta), y si un servidor responde 200 en lugar del rango, se vuelve a olfatear desde el byte 0.
Riesgo aceptado, igual que Chrome (ORB v0.1): un HTML que empieza por texto, JSONP y un prefijo que refleje el servidor
pasan. Pendiente: sustituir el olfateo final por el analisis de JavaScript que pide ORB, en un proceso aislado aparte
(no en el navegador) y con limite de tamano.

COOP, COEP y `crossOriginIsolated` (`rsm_net::isolation`; reparto en `docs/ARCHITECTURE.md`): cabeceras como elementos de
structured fields (distinguen mayusculas; repetidas, con basura o fuera de un contexto seguro valen `unsafe-none`). Con la COEP
del documento, `require-corp` exige CORP a lo `no-cors` de otro origen (`BlockReason::Corp`), `credentialless` quita las
cookies a esas peticiones (ni las envia ni guarda las que lleguen) y el guion de un worker dedicado tiene que traer COEP
(`BlockReason::Coep`). CORP se comprueba en cada salto de una redireccion. La cache HTTP separa lo pedido sin credenciales
(como `SplitCacheByIncludeCredentials` de Chrome): una respuesta personalizada con cookies no llega a un documento
`credentialless`. Permissions Policy (`rsm_net::permissions_policy`: cabecera y atributos `allow` y
`allowfullscreen`) para `cross-origin-isolated`, `fullscreen` y `picture-in-picture`; la cabecera se analiza, por rasgo, en una pasada lineal y sin tope propio, como Chrome (lo acota el de las cabeceras, 256 KiB); el renderer
pasa del atributo `allow` solo directivas enteras hasta 4 KiB. Comparado con
Chrome con paginas propias en 127.0.0.1 (COOP+COEP, COOP+`credentialless`, con `Permissions-Policy` que lo quita, solo COOP,
solo COEP, sin nada): mismo `crossOriginIsolated`, misma resolucion de `performance.now()` (5 us y 100 us), mismos scripts
bloqueados o cargados, mismas cookies, mismos workers y mismos marcos cargados y aislados, y `SharedArrayBuffer` solo con `crossOriginIsolated`.

Credenciales de cada subrecurso, comparadas con Chrome con un servidor del mismo sitio y otro origen que apunta la cookie
de cada peticion (22 casos): sin `crossorigin`, los scripts clasicos (del parser, adelantados por el analisis especulativo,
creados desde JS), `importScripts`, imagenes, hojas de estilo con su `@import` y sus `url()`, marcos, audio, `sendBeacon` y
`<link rel=preload>` llevan cookies; las fuentes, los modulos, `fetch` y XHR por defecto y todo con `crossorigin=anonymous`,
no. Igual que Chrome en los 22 (las cookies de terceros siguen su propia politica). Desviacion de la norma, a proposito:
`importScripts` pide con credenciales `include`; la norma deja el valor por defecto de una peticion (`same-origin`), pero
Chrome envia las cookies (medido en esa misma comparacion) y se sigue a Chrome.
Pendiente: informes (`report-to`, `-Report-Only`, Reporting API) y marcos `credentialless`.

Cabeceras de petición en el orden de Chrome (pseudo-campos de HTTP/2 incluidos: `:method`, `:authority`, `:scheme`,
`:path`). Client Hints de agente de usuario (apagadas por defecto, ver webapi.md): las de baja entropía (`Sec-CH-UA`, `-Mobile`, `-Platform`) en toda petición a
un origen confiable; las de alta entropía, las que pidió con `Accept-CH` el origen de nivel superior (en la respuesta a una
navegación de nivel superior), y solo a ese mismo origen: sin delegación por Permissions-Policy, ningún otro las recibe. Lo
pedido se borra con las cookies (por sitio o por fecha) y, con más de 1024 orígenes, se olvida el menos usado.

Huella de red frente a Google /search (experimento del 2026-12-21; nada de esto está en el código): Chrome sin cabeza
desde el mismo equipo obtiene resultados; RSmium va a `/sorry`, también con la cabecera, el orden y las Client Hints de
Chrome. Con los SETTINGS de HTTP/2 de Chrome (65536 / sin push / 6291456 / 262144, sin `MAX_CONCURRENT_STREAMS`),
`WINDOW_UPDATE` de 15663105 y prioridad exclusiva de peso 256 en HEADERS, sigue en `/sorry` (una sola prueba, tras el
control de Chrome): HTTP/2 por sí solo no lo decide. Un relé con JavaScript y cabeceras de Chrome pero TLS de OpenSSL y
HTTP/1.1 también acabó en `/sorry`. Lo que queda es el ClientHello, que con Schannel no se puede cambiar (ni orden, ni
GREASE, ni extensiones). Capturado en loopback:
- Chrome 159: GREASE (cifrados, extensiones, grupos, versiones), X25519MLKEM768, ALPS (17613), compresión de
  certificados (27), ECH (65037), `status_request`, SCT, firmas ML-DSA; orden de extensiones aleatorio en cada conexión.
- Schannel (RSmium): sin GREASE ni ninguna de esas extensiones, con `post_handshake_auth` (49), cifrados AES-256
  primero y CBC con SHA-384/256, firmas con SHA-1 y orden fijo. Es la huella de los clientes de Windows (.NET, PowerShell).
Probar el ClientHello exige un cliente TLS propio (también hará falta para Linux); con Schannel no hay forma.

No soportado o pendiente:
- HTTP/3 y autenticación HTTP. Las respuestas 206 no se guardan en caché.
- Prioridades: se envía la cabecera `priority` (RFC 9218) como Chrome, solo en HTTP/2 (documento, hojas y fuentes
  antes que scripts, y estos antes que imágenes), pero el cliente no reordena sus propias peticiones.
- Cuerpos de subida en streaming: el cuerpo se tiene entero antes de pedir (`Body`; `upload_progress` avisa de lo
  escrito). Por HTTP/1.1, abandonar la petición cierra la conexión y suelta el cuerpo aunque el servidor no lea; por
  HTTP/2, si el servidor deja de leer la conexión entera, no se suelta hasta que la escritura vence (60 s). Una
  respuesta que llega a media subida corta el envío y se entrega.
- Lista de precarga HSTS.
- Cookies particionadas (CHIPS): la clave es solo el sitio de nivel superior, sin el bit de antecesor de otro sitio que
  añadió Chrome. Tope de 180 cookies y 10 KiB por sitio en cada partición.
- Proxy del sistema: solo proxy HTTP explícito, y con proxy no se aplica la protección de red local.
- HTTPS primero se aplica también a las direcciones IP que no son de loopback.
- Las entradas HSTS guardadas por versiones anteriores no tienen fecha: solo se borran al borrar desde siempre.
