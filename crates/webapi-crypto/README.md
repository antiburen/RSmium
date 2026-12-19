# rsm-webapi-crypto

WebCrypto para scripts: `crypto.subtle` y `CryptoKey` sobre `rsm-crypto`. Salio de `rsm-webapi` (docs/DIVISION-DE-CRATES.md): el nucleo
(`rsm-webapi-core`) lo llama por sus enganches (`areas.rs`) y la fachada `rsm-webapi` lo registra y lo
reexporta.

## Dependencias permitidas
`rsm-crypto`, `rsm-js`, `rsm-webapi-core`.

## Interfaz publica
Ninguna para integradores: lo marcado `#[doc(hidden)]` es interno de rsm-webapi.

## Invariantes de seguridad
- Su estado va en `ObjData::Area` con tipos propios del area: un objeto de otra area, de otro tipo o un
  objeto corriente da el mismo error que siempre (`crates/webapi/tests/areas.rs`).
- El material de una clave se borra al soltarse su ultima referencia; solo en contextos seguros.

## Como probarlo
Por la fachada: `cargo test -p rsm-webapi` (`tests/window.rs`, `tests/areas.rs`) y la suite `wpt-engine` (`WebCryptoAPI`).

## Archivos clave
`src/subtle.rs`.
