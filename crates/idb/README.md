# rsm-idb

IndexedDB del lado del navegador: claves y rangos del estandar, formato de mensajes validado, motor con
transacciones, cursores y versiones, y registro en disco cifrado con compactacion y cuotas.

## Dependencias permitidas
`rsm-codec`.

## Interfaz publica
- `tlv`: corriente de listas entre renderer y navegador (y formato del registro).
- `key`: `Key`, `KeyPath`, `Range` y la comparacion del estandar.
- `engine`: `Backend`, `Client`, `Extractor`/`Injector` (los da `rsm-webapi`), `OriginKey`, `Quota`.
- `disk`: registro por origen con escritura atomica.

## Invariantes de seguridad
- Todo lo que llega del renderer es hostil: identificadores, ambitos, modos y tamanos se validan; un
  error de forma expulsa al renderer (lo decide el navegador).
- La particion y el origen los pone el navegador, nunca el renderer. Cuotas por origen y total.

## Como probarlo
`cargo test -p rsm-idb`; la API completa se prueba en `rsm-webapi` (`crates/webapi/tests/idb.rs` y la suite
`wpt-webapi IndexedDB`) y de extremo a extremo en `rsmium --test idb`.

## Archivos clave
`src/engine.rs`, `src/tlv.rs`, `src/key.rs`, `src/disk.rs`.
