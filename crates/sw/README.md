# rsm-sw

Service workers del lado del navegador, sin E/S: los registros de cada perfil, las colas de trabajos del estandar
(registrar, actualizar, quitar), la instalacion y la activacion con sus eventos, la comprobacion byte a byte de las
actualizaciones (script principal e importados), la regla de las 24 horas, `updateViaCache`, `Service-Worker-Allowed`,
la CSP del script, la vida de cada version con los plazos de Chrome, los clientes (controlador, `claim`, `matchAll`,
`get`, mensajes en los dos sentidos) y lo que se guarda en disco. Todavia no lo usa nadie (docs/estado/service-workers.md).

## Dependencias permitidas
`rsm-idb` (la corriente `tlv` por la que viajan los mensajes y el tipo `Client`) y `rsm-url`.

## Interfaz publica
- `registry`: `Registry` (`handle`, `fetched`, `attached`, `client_added`, `client_focus`, `client_cached`,
  `client_gone`, `controller_of`, `tick`, `script`, `store_script`, `csp`, `script_bytes`, `take_actions`, `take_dirty`,
  `load`, `clear`), `Action`, `Caller`, `ClientInfo`, `ClientKind`, `FrameKind`, `Fetched`, `Script`, `ScriptAnswer`,
  `State`, `ViaCache`, `Timeouts` y los topes.
- `op`: codigos, `check` (lo que el renderer comprueba antes de enviar), `ok` y `error`.
- `rules`: URL de script y de ambito, tipo MIME, ambito maximo y busqueda del registro de una URL.

## Invariantes de seguridad
- Todo lo que llega del renderer es hostil: un mensaje mal formado, o que su cliente no puede enviar (un documento que
  dice terminar un evento, un service worker que registra), es una violacion y el navegador expulsa al renderer.
- La particion, el origen, la URL del cliente, si es un contexto seguro y que hilo es cada service worker los pone el
  navegador. Un registro solo se ve desde su particion y origen; el script y el ambito, del mismo origen.
- El controlador de cada cliente lo decide este crate; ningun mensaje permite declararlo. Un service worker solo ve y
  avisa a clientes de su origen y particion, por un identificador que el navegador elige al azar.
- Topes: registros por origen, trabajos por ambito, promesas por cliente, scripts y bytes por version y por origen,
  eventos en vuelo, mensajes en cola y sus bytes.
- `#![forbid(unsafe_code)]`.

## Como probarlo
`cargo test -p rsm-sw`.

## Archivos clave
`src/registry.rs`, `src/registry/clients.rs`, `src/op.rs`, `src/rules.rs`.
