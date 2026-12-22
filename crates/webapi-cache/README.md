# rsm-webapi-cache

Cache Storage para scripts: `caches`, `CacheStorage` y `Cache`. La API esta en JavaScript (`cache.js`) y habla
con el motor del navegador (`rsm-cache`) por mensajes en el formato de `rsm-cache-wire`. El nucleo
(`rsm-webapi-core`) lo instala por su enganche (`areas.rs`) y la fachada `rsm-webapi` le entrega las respuestas.

## Dependencias permitidas
`rsm-idb` (solo la corriente `tlv`), `rsm-cache-wire`, `rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`. Nunca
`rsm-cache` (`pruebas/capas.txt`).

## Interfaz publica
Ninguna para integradores: lo marcado `#[doc(hidden)]` es interno de rsm-webapi.

## Invariantes de seguridad
- Solo en contexto seguro y con origen no opaco; la particion la pone el navegador, nunca la pagina.
- Nada sale hacia el navegador sin pasar los limites de `rsm-cache-wire` (cuerpos, lotes, cabeceras, nombres,
  `Cache` abiertos y bytes sin respuesta): el navegador expulsa al renderer que se los salta.
- Las respuestas del navegador se validan; una ilegible o a una peticion que no se hizo deja de escucharse.

## Como probarlo
Por la fachada: `cargo test -p rsm-webapi --test cache` (con un `rsm_cache::Engine` en el mismo hilo).

## Archivos clave
`src/cache.rs`, `src/cache.js`.
