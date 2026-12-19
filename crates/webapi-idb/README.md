# rsm-webapi-idb

IndexedDB para scripts: la API en JavaScript (`idb.js`) y su enlace con el motor de almacenamiento del navegador (`rsm-idb`) por mensajes. Salio de `rsm-webapi` (docs/DIVISION-DE-CRATES.md): el nucleo
(`rsm-webapi-core`) lo llama por sus enganches (`areas.rs`) y la fachada `rsm-webapi` lo registra y lo
reexporta.

## Dependencias permitidas
`rsm-idb`, `rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`.

## Interfaz publica
Ninguna para integradores: lo marcado `#[doc(hidden)]` es interno de rsm-webapi.

## Invariantes de seguridad
- Su estado va en `ObjData::Area` con tipos propios del area: un objeto de otra area, de otro tipo o un
  objeto corriente da el mismo error que siempre (`crates/webapi/tests/areas.rs`).
- Los valores se clonan y se validan al cruzar al navegador; la corriente de entrada rota deja de
  escucharse.

## Como probarlo
Por la fachada: `cargo test -p rsm-webapi` (`tests/idb.rs`) y la suite `wpt-webapi` (`IndexedDB`).

## Archivos clave
`src/idb.rs`, `src/idb.js`.
