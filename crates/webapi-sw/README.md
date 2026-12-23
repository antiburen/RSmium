# rsm-webapi-sw

Service workers para scripts: `navigator.serviceWorker`, `ServiceWorkerRegistration` y `ServiceWorker` en las
ventanas, y `ServiceWorkerGlobalScope` y `ExtendableEvent` en el hilo de un service worker. La API esta en
JavaScript (`sw.js`) y habla con el registro del navegador (`rsm-sw`, en `rsm-host`) por los mensajes de
`rsm_sw::op`. El nucleo (`rsm-webapi-core`) lo instala por su enganche (`areas.rs`) y arranca el hilo
(`worker/service.rs`); la fachada `rsm-webapi` le entrega las respuestas.

## Dependencias permitidas
`rsm-idb` (solo la corriente `tlv`), `rsm-sw` (codigos y forma de los mensajes), `rsm-js`, `rsm-webapi-host`,
`rsm-webapi-core` (`pruebas/capas.txt`).

## Interfaz publica
Ninguna para integradores: lo marcado `#[doc(hidden)]` es interno de rsm-webapi.

## Invariantes de seguridad
- Solo si el integrador lo ofrece (opcion apagada): sin ella no existe nada, ni `navigator.serviceWorker`.
- En una ventana, solo en contexto seguro y con origen no opaco; la particion y el origen los pone el navegador.
- Nada sale sin pasar `rsm_sw::op::check`, lo mismo que comprueba el navegador.

## Como probarlo
`cargo test -p rsm-browser --test service_worker` (con sus procesos, servidor en loopback).

## Archivos clave
`src/sw.rs`, `src/sw.js`.
