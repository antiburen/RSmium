# rsm-cache-wire

Formato compartido de los mensajes de Cache Storage entre el renderer (`rsm-webapi-cache`) y el navegador (`rsm-cache`):
listas de `rsm_idb::tlv` con un codigo de operacion (`Call`) y su respuesta (`Reply`). No tiene motor ni disco: existe
para que el renderer no enlace el motor del navegador (`prohibido rsm-renderer rsm-cache` en `pruebas/capas.txt`).

## Dependencias permitidas
`rsm-idb` (solo por `tlv`; ver `docs/DIVISION-DE-CRATES.md`).

## Interfaz publica
- `Call` (peticiones del renderer) y `Reply`/`Outcome` (respuestas del navegador), con `encode` y `decode`.
- `Request`, `Response`, `ResponseType`, `Options`, `Mode`, `Target`, `BatchOp`, `Failure`.
- Limites: `MAX_NAME`, `MAX_URL`, `MAX_HEADERS`, `MAX_HEADER_BYTES`, `MAX_BODY`, `MAX_BATCH`, `MAX_RESULTS`...

## Invariantes de seguridad
- La validacion la hace siempre el lado que recibe: `decode` comprueba forma, tipos, cuentas, longitudes y caracteres
  (URL http(s) sin espacios ni controles, nombres de cabecera en minusculas y validos, valores sin saltos de linea).
- El navegador nunca se fia de lo que llega: un `Call` que no se lee es una violacion y expulsa al renderer. El renderer
  tampoco se fia de las respuestas.
- Nada reserva memoria por un tamano declarado: los tamanos son los de los datos presentes.

## Como probarlo
`cargo test -p rsm-cache-wire` (ida y vuelta, mensajes mal formados y bytes al azar).

## Archivos clave
`src/lib.rs`.
