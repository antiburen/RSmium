# rsm-webapi-media

Elementos multimedia para scripts: `HTMLMediaElement`, `TimeRanges`, `MediaError`, pistas de texto y Media Source Extensions (`MediaSource`, `SourceBuffer`). Salio de `rsm-webapi` (docs/DIVISION-DE-CRATES.md): el nucleo
(`rsm-webapi-core`) lo llama por sus enganches (`areas.rs`) y la fachada `rsm-webapi` lo registra y lo
reexporta.

## Dependencias permitidas
`rsm-dom`, `rsm-js`, `rsm-media`, `rsm-webapi-host`, `rsm-webapi-core`.

## Interfaz publica
Ninguna para integradores: lo marcado `#[doc(hidden)]` es interno de rsm-webapi.

## Invariantes de seguridad
- Su estado va en `ObjData::Area` con tipos propios del area: un objeto de otra area, de otro tipo o un
  objeto corriente da el mismo error que siempre (`crates/webapi/tests/areas.rs`).
- Limites de promesas de `play()`, de pistas anadidas por script y de los datos de MSE.

## Como probarlo
Por la fachada: `cargo test -p rsm-webapi` (`tests/extras.rs`, `tests/areas.rs`) y la suite `wpt-engine` (`media-source`, `media-elements`).

## Archivos clave
`src/media.rs`, `src/mse.rs`.
