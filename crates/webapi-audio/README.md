# rsm-webapi-audio

Web Audio para los scripts de una ventana: `AudioContext`, `OfflineAudioContext`, los nodos,
`AudioParam`, `AudioBuffer` y `decodeAudioData`, con la forma de Chrome.

- `src/audio.js`: las interfaces, sus comprobaciones, los estados de los contextos, las promesas y los
  eventos. Se evalua al primer uso de cualquiera de sus nombres globales.
- `src/audio.rs`: las primitivas que usa `audio.js` (un grafo de `rsm-webaudio` por contexto, su reloj,
  la salida por `Host::audio_*`, la decodificacion de WAV y los eventos de confianza).
- `src/decode.rs`: `decodeAudioData` de audio comprimido por pasos (Opus en WebM y Ogg), con los
  decodificadores de `rsm-codecs` y los demultiplexores de `rsm-media`.

El nucleo (`rsm-webapi-core`) la instala por su enganche `areas::Areas::audio_install`; la fachada
`rsm-webapi` lo registra. Estado y lo pendiente: `docs/estado/webaudio.md`.
