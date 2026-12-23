# rsm-coord

`BroadcastChannel` y Web Locks del lado del navegador, sin E/S: que canales tiene abiertos cada documento o worker,
a quien llega cada mensaje, las colas de locks y lo que espera a que una pagina procese lo anterior. Lo usa
`rsm-host`, que recibe las ordenes de los renderers y envia lo que este crate devuelve.

## Dependencias permitidas
`rsm-protocol` (las ordenes, los eventos y los topes), `rsm-url` (el origen) y `rsm-sys` (bytes al azar para el
`clientId`).

## Interfaz publica
`CoordHub` (`broadcast`, `targets`, `post`, `returned`, `forget_sender`, `pending_of`, `locks`, `refuse_lock`, `gone`,
`take_out`, `has_out`), `Client`, `Key`, `Held`, `Out` y `client_id`.

## Invariantes de seguridad
- El ambito (origen, particion, incognito) lo pone el navegador; el renderer solo elige sus numeros de canal y de
  peticion y nunca nombra a otro cliente.
- Topes por documento y por proceso: clientes, canales, locks, mensajes sin entregar y sus bytes, y consultas.
- `#![forbid(unsafe_code)]`.

## Como probarlo
`cargo test -p rsm-coord`.
