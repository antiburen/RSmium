# rsm-webapi-coord

Coordinacion entre pestanas para scripts: `BroadcastChannel` y Web Locks (`navigator.locks`, solo en
contextos seguros). La API en JavaScript (`coord.js`) se instala al primer uso, como IndexedDB; el
reparto de mensajes y las colas de locks las lleva el navegador (`rsm_host::coord`), al que se habla
con `Host::coord_send` y que contesta con `CoordEvent`. El nucleo (`rsm-webapi-core`) lo llama por
sus enganches (`areas.rs`) y la fachada `rsm-webapi` lo registra.

## Dependencias permitidas
`rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`.

## Interfaz publica
Ninguna para integradores: lo marcado `#[doc(hidden)]` es interno de rsm-webapi.

## Invariantes de seguridad
- El ambito (perfil, particion y origen) lo pone el navegador a partir del documento; el renderer
  solo elige numeros de canal y de peticion, que valen dentro de su propio documento o worker.
- Los mensajes se clonan al enviar y se reconstruyen al recibir; lo que no se reconstruye da
  `messageerror`. Cada mensaje entregado se acusa (`Delivered`) para que el navegador lleve la cuenta
  de lo pendiente y deje de enviar a quien no lo consume.
- La bandeja de entrada esta acotada y se vacia por tandas de tareas.
- Un documento con canales abiertos, locks o peticiones no entra en la cache de ida y vuelta.

## Como probarlo
`cargo test -p rsm-webapi --test coord`, `cargo test -p rsm-host coord` y, con procesos reales,
`cargo test -p rsmium --test coord`.
