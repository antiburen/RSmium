# rsm-webapi-streams

Flujos para scripts (Streams Standard): `ReadableStream` (tambien de bytes, con lectores BYOB),
`WritableStream`, `TransformStream`, las estrategias de colas, `TextEncoderStream`, `TextDecoderStream`,
`CompressionStream` y `DecompressionStream`. Sustituye al `ReadableStream` basico de `rsm-webapi-core`: el
nucleo crea y lee los flujos de los cuerpos (`fetch`, `Response`, `Blob`) por los enganches que este crate
deja al instalarse (`areas.rs`, `streams_install`), y la fachada `rsm-webapi` lo registra.

## Dependencias permitidas
`rsm-codec`, `rsm-js`, `rsm-webapi-core`.

## Interfaz publica
`install`, para rsm-webapi; los topes `MAX_CODEC_BYTES` y `MAX_CODECS`.

## Invariantes de seguridad
- Los algoritmos estan en JavaScript (`streams.js`) y guardan los intrinsecos al instalarse: la pagina puede
  cambiar `Promise.prototype.then` o `WeakMap.prototype.get` sin ver el estado interno.
- Un flujo transferido por `postMessage` se queda en su realm, bloqueado y canalizado a un `MessagePort`; al
  otro lado solo llegan copias de los trozos (clonado estructurado).
- Lo nativo es lo minimo: separar un `ArrayBuffer` y comprimir o descomprimir. Un flujo de compresion acumula,
  o uno de descompresion saca, como mucho `MAX_CODEC_BYTES` (contra bombas), y hay como mucho `MAX_CODECS`
  vivos por ventana.
- Los datos comprimidos vienen de la red o de la pagina: los descomprime `rsm-codec`, sin `unsafe`.

## Como probarlo
`cargo test -p rsm-webapi --test streams` y la suite `wpt-engine` (`streams`, `compression`,
`encoding/streams`).

## Archivos clave
`src/streams.js`, `src/lib.rs`.
