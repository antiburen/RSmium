# Service workers

**Resumen:** hecho el lado del navegador sin E/S (`rsm-sw`): registro, trabajos, ciclo de vida, clientes y mensajes.
Todavia no esta conectado: para las webs no existen (`'serviceWorker' in navigator` es `false`).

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
- La CSP de las cabeceras del script se aplica a las peticiones del service worker.
- Todo detras de una opcion del integrador, apagada, hasta que se intercepten peticiones: una web que ve la API y
  espera `controller` se quedaria esperando.

## Plazos y topes

| Que | Aqui | Chrome |
|---|---|---|
| Parada sin eventos | 30 s | 30 s |
| Plazo de un evento (con `waitUntil`) | 5 min | 5 min |
| Arranque de una version nueva / instalada | 5 min / 60 s | 5 min / 60 s |
| Registros por particion y origen | 32 | sin tope propio conocido (cuota de disco) |
| Eventos `message` en vuelo por hilo | 16 (los demas esperan) | sin tope propio conocido |
| Mensajes pendientes por particion y origen | 1024 y 64 MiB (lo de mas se descarta) | sin tope propio conocido |
| Un mensaje | 64 MiB | |
| Scripts: cada uno / por version / por origen | 32 / 128 / 256 MiB | sin tope propio conocido (cuota de disco) |
| Scripts por version | 1024 | |
| Trabajos en cola por ambito, promesas pendientes por cliente | 64, 256 | |

Los plazos se pueden cambiar en las pruebas.

## Etapas

1. `rsm-sw` (hecho).
2. Protocolo, navegador, renderer y API: `register`/`update`/`unregister`, `install`/`activate`/`waitUntil`,
   `skipWaiting`, con todas las negativas (contexto no seguro, otro origen, ambito, sitio o terceros bloqueados,
   `sandbox`, `worker-src`). En memoria.
3. Clientes: `controller`, `claim`, `matchAll`, `postMessage`, plazos y un service worker colgado.
4. Disco cifrado por particion, cuota comun con IndexedDB, incognito y borrado de datos.
5. Puertos transferidos en `postMessage`.

Despues: `FetchEvent` e intercepcion. Fuera: push, sincronizacion, notificaciones y `navigationPreload`.
