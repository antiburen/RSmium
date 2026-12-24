# Service workers

**Resumen:** conectados el registro, el ciclo de vida, los clientes, el disco y los puertos (etapas 1 a 5), detras de la opcion
`HostConfig::service_workers`, apagada por defecto: para las webs no existen (`'serviceWorker' in navigator` es
`false`).

## Como esta hecho

`rsm-sw` (registro, sin E/S) en el navegador, unido en `rsm-host` (`host/service_workers.rs`); la API para scripts
en `rsm-webapi-sw`; el hilo, en `rsm-webapi-core` (`worker/service.rs`). Mensaje `ServiceWorker` (600) en los dos
sentidos y `StartServiceWorker` (601). El controlador va por el mismo `ServiceWorker` y `rsm-webapi-sw` lo guarda para
que la pagina lo lea aunque aun no hubiera usado la API. Pruebas: `cargo test -p rsmium --test service_worker`.

## Decisiones

- El service worker corre en una pagina oculta del renderer de su sitio, con su propio hilo. No es una pestana, no
  abre dialogos ni ventanas, no suena y no sale en la sesion guardada ni en el historial; su proceso cuenta para los
  topes como los demas.
- Mensajes propios en el protocolo (rango 600), no por la corriente de otra API.
- El navegador decide el controlador de cada documento al navegar y en `claim()`; el renderer nunca lo declara. Los
  identificadores de cliente son aleatorios, no se reutilizan y solo se entregan a su mismo origen y particion.
- Las paginas en la cache de atras/adelante no retienen versiones ni salen en `matchAll`; si una activacion o un
  `claim` les cambiaria el controlador, se expulsan, como Chrome.
- Marcos de terceros: la misma decision de particion o bloqueo que IndexedDB.
- Borrar los datos de un sitio, bloquearlo despues de registrar y «borrar al cerrar» olvidan sus registros y paran sus
  hilos, por el mismo camino que IndexedDB y Cache Storage.
- En la pagina se sueltan los registros sin ninguna version y las versiones `redundant`: queda solo lo que el script
  conserve. En el navegador, sin nada en marcha ni pendiente el reloj no reserva ni hace nada, y no hay temporizador propio:
  los plazos se miran en el que la aplicacion ya tiene (250 ms).
- La CSP de las cabeceras del script se aplica a las peticiones del service worker.
- Son clientes los documentos HTTP(S) de contexto seguro, con o sin controlador. Al recargar, el documento nuevo es
  cliente antes de que el anterior deje de serlo: la version que espera no se activa solo por recargar.
- `matchAll` da primero las ventanas, la ultima con foco delante. El foco y la visibilidad los pone el navegador.
- Los mensajes a una pagina esperan a `startMessages()`, a `onmessage` o a que se acabe de leer el documento.
- Un `MessagePort` transferido a o desde un service worker pasa por el navegador, como los de otra ventana. Mientras
  el mensaje espera (el hilo puede estar arrancando), sus puertos y lo que se les escriba esperan en el navegador
  (`host/service_workers/ports.rs`), sin devolver su sitio en la ventana a quien escribe. Antes del mensaje, el
  navegador avisa al destino de que puertos trae (`PortsArrive`, 703). Si el registro descarta el mensaje, por lo que
  sea, se suelta todo y los otros extremos se cierran. Si quien lo mando navega o se cierra, su proceso recupera la
  ventana y el mensaje sigue esperando.
- Lo que provoca un service worker (mensajes a si mismo o a otro) no alarga ninguna vida mas alla de la que le
  quedaba a quien lo provoco: ni el hilo que arranca ni el evento.
- Todo detras de una opcion del integrador, apagada, hasta que se intercepten peticiones: una web que ve la API y
  espera `controller` se quedaria esperando.

## Plazos y topes

| Que | Aqui | Chrome |
|---|---|---|
| Parada sin eventos | 30 s | 30 s |
| Plazo de un evento (con `waitUntil`) | 5 min | 5 min |
| Arranque de una version nueva / instalada | 5 min / 60 s | 5 min / 60 s |
| Registros por particion y origen | 32 | sin tope propio (cuota de disco) |
| Eventos `message` en vuelo por hilo | 16 (los demas esperan) | sin tope propio conocido |
| Mensajes pendientes por particion y origen | 1024 y 64 MiB (lo de mas se descarta) | sin tope propio conocido |
| Un mensaje | 64 MiB | |
| Mensajes con puertos esperando: por particion y origen / por particion / total (incognito aparte en los dos primeros) | 256 / 512 / 2048 (el nuevo de quien se pasa no llega) | sin tope propio conocido |
| Guardado para sus puertos: mensajes por uno; bytes en los mismos tres niveles | 256; 64 / 128 / 512 MiB, o un mensaje si no hay nada (lo de mas se descarta) | sin tope propio conocido |
| Scripts: cada uno / por version / por origen | 32 / 128 / 256 MiB | sin tope propio conocido (cuota de disco) |
| Scripts por version | 1024 | |
| Trabajos en cola por ambito, promesas pendientes por cliente | 64, 256 | |
| Hilos en marcha / descargas de scripts a la vez (todo el navegador) | 32 / 16 | sin tope propio conocido |

Los plazos se pueden cambiar en las pruebas.

El tope de 32 registros por origen y particion es una decision nuestra, no de Chrome: si una web real llega ahi, se sube.

## Etapas

1. `rsm-sw` (hecho).
2. Protocolo, navegador, renderer y API (hecho): `register`/`update`/`unregister`, `install`/`activate`/`waitUntil`,
   `skipWaiting`, con todas las negativas (contexto no seguro, otro origen, ambito, sitio bloqueado, `sandbox`,
   `worker-src`; los marcos de terceros, en su particion). En memoria.
3. Clientes (hecho): `controller` y `controllerchange`, `claim`, `clients.get`/`matchAll`, `postMessage` entre pagina y
   service worker en los dos sentidos (y de un service worker a otro), `ExtendableMessageEvent`, expulsion de la cache
   de atras/adelante, plazos y un service worker colgado.
4. Disco (hecho): un archivo cifrado por particion y origen, cuota comun, incognito y borrado de datos.
5. Puertos (hecho): `MessagePort` transferidos en `postMessage` en los dos sentidos. Un puerto no mantiene vivo al
   service worker: al pararse el hilo, sus puertos se quedan sin nadie al otro lado.

## Disco

- `Service Workers` en el perfil: un archivo por particion y origen (`rsm-host`, `service_workers/store.rs`), con sus
  registros activos y en espera y sus scripts, sellados con DPAPI. La que se esta instalando no se guarda. La carpeta
  se crea con el primer registro; incognito nunca escribe.
- Al arrancar solo se lee de que es cada archivo; el resto, con el primer documento de su particion y origen. Lo que
  quedo en espera se activa entonces.
- Cada escritura es entera (temporal, a disco y renombrado): un corte deja el archivo anterior o el nuevo, y el
  temporal a medias se borra al arrancar. El disco va en su propio hilo (`sw-disk`): abrirlo no retrasa el arranque y
  guardar no se espera; leer lo de un sitio la primera vez, borrar y cerrar esperan a que la cola este hecha. Un archivo estropeado, o que no se descifra en tres arranques y a lo largo de
  un dia, se borra y la web vuelve a registrar. Uno que no se
  puede leer (tomado, o sin descifrar) no se toca: lo nuevo va a otro, de dos vale el ultimo que cambio y el otro se
  va al borrar el sitio. Limites: si no se lee ni su cabecera y la sesion no ha usado ese sitio, solo lo alcanza
  «borrar todo»; y el borrado por periodo se lo lleva aunque sea anterior.
- Lo que cambia se escribe como mucho cada segundo y al salir: un corte puede perder ese ultimo segundo.
- Cuota: los scripts cuentan con IndexedDB y Cache Storage en la del sitio (512 MiB; 256 MiB en incognito), en los
  dos sentidos, y `navigator.storage.estimate()` los suma. Ademas, 256 MiB por particion y origen.
- Borrar datos de un sitio, bloquearlo y «borrar al cerrar» quitan sus archivos, tambien los aun sin leer. «Borrar
  datos de navegacion» quita los escritos en el periodo (un registro que se actualiza cuenta como escrito entonces).

## Lo que falta en los clientes

- Los workers `blob:` y `data:` no son clientes (abajo, «Workers y `keepalive`»), y `postMessage` a un cliente que es
  un worker no llega a ninguna parte.
- Los documentos `about:blank`, `about:srcdoc`, `data:` y `blob:` no son clientes ni heredan el controlador.
- El identificador del cliente de una navegacion se reserva al pedirla (es el `resultingClientId`), pero el
  controlador se decide al crearse el documento: un registro que se active entre la peticion y la respuesta ya lo
  controla. `clients.get(resultingClientId)` no lo da hasta que el documento existe.
- `clients.openWindow()` y `WindowClient.focus()` se rechazan (no hay notificaciones en las que pulsar) y
  `WindowClient.navigate()` no existe.
- Lo que un service worker tiene en vuelo hacia un cliente no pasa de 64 MiB (128 MiB entre todos los de su origen y
  particion): la pagina avisa de lo que ya recibio y lo que no cabe se descarta. Una pagina parada o cargando no
  hace crecer la memoria. En Chrome no hay este tope.
- Los envios no esperan como los de `window.postMessage`: su cupo es el de los envios de WebSocket (80 000 de golpe y
  40 000 por segundo, contando los avisos de recibido); por encima, el renderer se expulsa.

Despues: `FetchEvent` e intercepcion (abajo). Fuera: push, sincronizacion y notificaciones.

## Intercepcion de `fetch`

Entregas: (1, hecha) el punto unico y la respuesta alimentada, sin cambio de conducta; (2, hecha) subrecursos de los
documentos: el evento, `respondWith`, vuelta a la red y cuerpo a trozos; (3, hecha) navegaciones de pestanas y marcos;
(4, hecha) workers como clientes, `keepalive`, medios y `navigationPreload`; (5) encender la opcion, que es decision
aparte y pide pasar antes `service-workers/` de WPT. Hasta entonces sigue apagada y `navigator.serviceWorker`, oculto.

- Decide el navegador. Toda peticion de un documento controlado y toda navegacion de marco o de pestana pasa por
  `Processes::fetch_as` (`rsm-host`, `service_workers/fetch.rs`), que devuelve un `rsm_net::Fetch` como el de la red.
  Sin version activa que escuche `fetch`, es el de la red; con ella, uno que alimenta el hilo (`Fetch::fed`): lo que
  hay despues (descarga, comprobaciones, redirecciones) no cambia. Las navegaciones se asignan por ambito y los
  subrecursos por el controlador. No se interceptan las peticiones del propio service worker, sus scripts ni
  WebSocket.
- Mensajes: al hilo, el evento con la peticion, `clientId`, `resultingClientId` y el cuerpo; del hilo, «sigue a la
  red» o la respuesta, sus trozos y el fin. El navegador guarda la peticion original y hace el la vuelta a la red.
- El hilo no es de fiar. Su respuesta no es de la red (ni `Set-Cookie`, ni HSTS, ni cache HTTP); el tipo se valida
  contra la peticion guardada y si no cuadra es error de red (opaca solo en `no-cors`, `cors` nunca en `same-origin`,
  `opaqueredirect` solo en `manual`, redirigida solo en `follow`). CSP, COEP y CORP salen de sus cabeceras por el
  mismo camino que las de la red; la CSP de la peticion y el contenido mixto se juzgan antes de interceptar.
- Navegaciones (abajo): `redirect` es `manual` y cada salto vuelve a buscar service worker por ambito.
- Una respuesta opaca entregada a un cliente con `require-corp` pasa la comprobacion de CORP con su origen real. Su
  tamano no se revela: `integrity` y Resource Timing salen de lo que llega.
- De una opaca no sale del hilo ni un byte: el navegador guarda la que descargo para el (`parked.rs`, tambien para
  los documentos) y le numera la cabecera; si el hilo la da de respuesta, se entrega esa, las veces que haga falta. La
  Cache API la guarda entera y la devuelve con otro numero ([cache.md](cache.md)), asi que funciona sin red. Una de
  mas de 16 MiB no se guarda entera: se puede dar de respuesta una vez.
  Lo que ocupan esta acotado aunque muchas peticiones reciban la misma ([cache.md](cache.md)). Una sin numero vivo
  (desalojada o guardada sin contenido) se pide a la red como si no se hubiera contestado.
- Nunca se controlan: marcos con `sandbox` sin `allow-same-origin`, `data:` y origenes opacos. Los de terceros, en su
  particion, con la regla de IndexedDB. La recarga forzada no pasa por el service worker. Incognito, aparte.
- Medios (abajo): cada rango pasa por el service worker del documento; no se mezclan respuestas de otra URL ni
  opacas con las que no lo son.
- Fallos: si el hilo no arranca, a la red; si `respondWith` se rechaza o el hilo muere con la respuesta a medias,
  error de red. Vale el plazo de 5 minutos. Lo que ya se entrego al hilo pudo salir con su `fetch(event.request)`:
  sin respuesta, solo se repite en la red una navegacion `GET` o `HEAD`; un formulario es error de red (enviado dos
  veces es una compra repetida). Chrome, al vencer el plazo, va a la red tambien con los envios.
- Topes: 64 eventos en vuelo por version, 4 MiB sin consumir por respuesta y 32 MiB por renderer entre todas (a
  una sin nada pendiente nunca le faltan 64 KiB, para que ninguna se quede parada). El hilo manda con credito (lo
  que se va leyendo, `Feed::Read`): un cliente que no lee lo frena, no acumula. Un renderer que manda cuerpo sin
  credito o fuera de orden se expulsa.
- Coste: al evaluar el script se anota si escucha `fetch`; si no, no se arranca el hilo.

## Workers y `keepalive`

- Un worker de red es cliente (`worker` o `sharedworker`) desde que pide su script, que responde el service worker de
  la URL del script, controle o no a quien lo crea; su controlador sale de esa URL. Lo que pide despues (con sus
  `import` e `importScripts`) va por su controlador. Deja de ser cliente al terminar.
- Uno `blob:` o `data:` no es cliente: lo que pide va por el controlador de su documento, con su identificador. Los
  anidados van como el que los crea.
- El navegador no manda nada del registro a un worker (no tienen `navigator.serviceWorker`).
- `keepalive`: como lo demas. Lo que un documento manda al irse pasa por el service worker que lo controlaba (se
  recuerdan los 32 ultimos), con el plazo de las demas `keepalive`.

## Medios

- Lo que pide un reproductor (`video`, `audio`) pasa por el hilo principal cuando la opcion esta encendida, y de ahi
  al service worker que controla al documento, con su `Range`. El `fetch(event.request)` del hilo sale con esa
  peticion (rango y credenciales), tambien a otro origen: el hilo por su cuenta no puede poner un `Range` en
  `no-cors`.
- Vale lo que ya se exige a la red: misma URL y misma opacidad en todos los rangos, el rango pedido y el mismo
  validador cuando lo hay.
- Limites: `destination` es `video` tambien para `audio`; un medio de un `MediaSource` no pide nada.

## `navigationPreload`

- `registration.navigationPreload` (`enable`, `disable`, `setHeaderValue`, `getState`); se guarda con el registro.
- Con ella, una navegacion `GET` sale a la red a la vez que se avisa al service worker, con
  `Service-Worker-Navigation-Preload`; `preloadResponse` es esa respuesta. La que el hilo no llega a recoger se corta
  al acabar el evento. Sin `respondWith`, la vuelta a la red es otra peticion, como en Chrome.
- El hilo la recoge con una peticion suya en cuanto recibe el evento, que pasa por la `connect-src` del service
  worker (en Chrome no).

## Navegaciones

`rsm-host`, `service_workers/navigate.rs`. La aplicacion pide los documentos de pestana con `Processes::fetch_tab`;
los de marco pasan por el mismo sitio.

- La URL del documento es la actual de la peticion, nunca la que diga la respuesta: el origen sale de ella.
- Redirecciones: con un service worker de por medio la red las sigue de una en una (`Request::stepwise`, `follow.rs`),
  con las mismas reglas que de una vez. De lo que contesta el hilo: una opaca o una ya redirigida es error de red;
  una `opaqueredirect` vale (es lo que devuelve `respondWith(fetch(event.request))` ante un 302) y se sigue la
  `Location` que vio el navegador, nunca una que diga el renderer. Sin la suya guardada, a la red.
- El `fetch(event.request)` del hilo sale con la peticion que hizo el navegador (iniciador, cookies y cabeceras), una
  sola vez y mientras viva el evento (con sus `waitUntil`). Lo demas que pida el hilo es una peticion suya, del mismo
  origen.
- El proceso se elige despues, con las cabeceras ya validadas (COOP, COEP, `sandbox` de la CSP). Un renderer que
  mienta sobre ellas solo se perjudica a si mismo: el origen, las cookies y que proceso puede estar aislado no salen de
  lo que diga.
- Candado: el certificado con el que llego el script de la version, que es del mismo origen y es por donde entro el
  codigo que construye la respuesta. Si llego sin TLS (`localhost`), sin candado, como esa pagina sin service worker.
  Nunca se ensena un certificado de otro origen. Una actualizacion que trae el mismo script renueva lo apuntado de la
  conexion (si no salio de la cache).
- Espacio de direcciones: el de la conexion que trajo el script, guardado con la version.
- Recarga forzada: no pasa por el service worker y el documento nace sin controlador.
- Lo que no es `http(s)` (paginas internas) no se intercepta. Una descarga que salga de una respuesta del script pasa
  por el mismo camino que una de la red.
- Un envio de formulario llega al service worker si su cuerpo no pasa de 63 MiB (el mensaje son 64); mayor, a la red.

Limites conocidos:

- Los marcos de una pagina cargada con recarga forzada si pasan por el service worker.
- No hay un plazo corto propio de las navegaciones, como en Chrome: con un hilo que no contesta, la carga espera
  los plazos del arranque y del evento (60 s y 5 min) o a que el usuario la detenga (o recargue forzando). Se
  estudio uno de 10 s: con un servidor lento, un `fetch` del hilo con un `Request` nuevo acabaria en un `GET`
  repetido, algo que ninguna web espera.
- Una `opaqueredirect` sacada de Cache Storage no tiene la `Location` guardada: va a la red.
