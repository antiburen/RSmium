# Service workers

**Resumen:** conectados el registro, el ciclo de vida, los clientes y el disco (etapas 1 a 4), detras de la opcion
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
5. Puertos transferidos en `postMessage`.

## Disco

- `Service Workers` en el perfil: un archivo por particion y origen (`rsm-host`, `service_workers/store.rs`), con sus
  registros activos y en espera y sus scripts, sellados con DPAPI. La que se esta instalando no se guarda. La carpeta
  se crea con el primer registro; incognito nunca escribe.
- Al arrancar solo se lee de que es cada archivo; el resto, con el primer documento de su particion y origen. Lo que
  quedo en espera se activa entonces.
- Cada escritura es entera (temporal, a disco y renombrado): un corte deja el archivo anterior o el nuevo, y el
  temporal a medias se borra al arrancar. Un archivo estropeado se borra y la web vuelve a registrar. Uno que no se
  puede leer (tomado, o sin descifrar) no se toca: lo nuevo va a otro, de dos vale el ultimo que cambio y el otro se
  va al borrar el sitio. Limites: si no se lee ni su cabecera y la sesion no ha usado ese sitio, solo lo alcanza
  «borrar todo»; y el borrado por periodo se lo lleva aunque sea anterior.
- Lo que cambia se escribe como mucho cada segundo y al salir: un corte puede perder ese ultimo segundo.
- Cuota: los scripts cuentan con IndexedDB y Cache Storage en la del sitio (512 MiB; 256 MiB en incognito), en los
  dos sentidos, y `navigator.storage.estimate()` los suma. Ademas, 256 MiB por particion y origen.
- Borrar datos de un sitio, bloquearlo y «borrar al cerrar» quitan sus archivos, tambien los aun sin leer. «Borrar
  datos de navegacion» quita los escritos en el periodo (un registro que se actualiza cuenta como escrito entonces).

## Lo que falta en los clientes

- Los workers dedicados y compartidos no son clientes: `matchAll` con `type: 'worker'` da una lista vacia.
- Los documentos `about:blank`, `about:srcdoc`, `data:` y `blob:` no son clientes ni heredan el controlador.
- El controlador se decide al crearse el documento, no al pedirlo: una version que se active entre la peticion y la
  respuesta ya lo controla. Se reservara al pedirlo cuando las navegaciones pasen por el service worker.
- `clients.openWindow()` y `WindowClient.focus()` se rechazan (no hay notificaciones en las que pulsar) y
  `WindowClient.navigate()` no existe.
- `postMessage` con un `MessagePort` en la lista de transferencia da `DataCloneError` (etapa 5).
- Lo que un service worker tiene en vuelo hacia un cliente no pasa de 64 MiB (128 MiB entre todos los de su origen y
  particion): la pagina avisa de lo que ya recibio y lo que no cabe se descarta. Una pagina parada o cargando no
  hace crecer la memoria. En Chrome no hay este tope.
- Los envios no esperan como los de `window.postMessage`: su cupo es el de los envios de WebSocket (80 000 de golpe y
  40 000 por segundo, contando los avisos de recibido); por encima, el renderer se expulsa.

Despues: `FetchEvent` e intercepcion. Fuera: push, sincronizacion, notificaciones y `navigationPreload`.
