# rsm-protocol

Mensajes binarios entre el navegador y los renderers (`ToRenderer`, `ToBrowser`) y con el proceso de
medios (`ToMedia`, `FromMedia`), con validacion completa al decodificar.

## Dependencias permitidas
Ninguna.

## Interfaz publica
`ToRenderer`, `ToBrowser`, `PROTOCOL_VERSION`, `limits`, los tipos de `types`, `media`, `autofill`, y
`wire` (`Wire`, `Reader`, `Writer`, macros `wire_enum!`, `wire_struct!`, `wire_unit_enum!`).

## Invariantes de seguridad
- Decodificar valida longitudes, UTF-8, etiquetas, booleanos, numeros finitos, bytes sobrantes y
  limites semanticos. Que un mensaje se decodifique no lo hace legitimo: el navegador comprueba que
  pagina, documento y peticion pertenecen al renderer.
- Etiquetas por area: cada enum de mensajes declara sus rangos (`// rango A..=B: area`) junto a el.
  Un mensaje nuevo toma la siguiente etiqueta libre de su area; un area nueva reserva un bloque de 100
  a partir de 200. `cargo x comprobar` rechaza etiquetas repetidas, rangos solapados y etiquetas fuera
  de rango. Cambiar una etiqueta existente obliga a subir `PROTOCOL_VERSION`.

## Como probarlo
`cargo test -p rsm-protocol` (ida y vuelta de cada mensaje y entradas mal formadas). Humo:
`-p rsm-protocol --lib`.

## Archivos clave
`src/msg.rs` (mensajes y rangos), `src/types.rs`, `src/wire.rs`, `src/media.rs`, `src/tests.rs`.
