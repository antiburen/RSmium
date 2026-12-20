# Web Audio (`rsm-webaudio`, `rsm-webapi-audio`)

## Hecho
- Interfaces con la forma de Chrome 159 (nombres, herencia, `length` de constructores y metodos,
  accesores de solo lectura y de lectura y escritura): `BaseAudioContext`, `AudioContext`,
  `OfflineAudioContext`, `AudioNode`, `AudioScheduledSourceNode`, `AudioParam`, `AudioBuffer`,
  `PeriodicWave`, `AudioListener`, `AudioDestinationNode`, todos los nodos de `BaseAudioContext` y sus
  constructores, `OfflineAudioCompletionEvent` y `AudioProcessingEvent`. La API se instala al primer uso
  de cualquiera de sus nombres (no cuesta nada a las paginas que no la usan). Solo en ventanas, no en
  workers (como Chrome).
- Proceso de la senal en Rust (`rsm-webaudio`, sin dependencias): cuanto de 128 tramas, mezcla de canales
  del estandar, automatizacion de `AudioParam` (a-rate y k-rate), y los nodos `Gain`, `ConstantSource`,
  `Oscillator` (con `PeriodicWave`), `AudioBufferSource`, `Analyser`, `Delay`, `StereoPanner`,
  `BiquadFilter`, `IIRFilter`, `WaveShaper`, `ChannelSplitter`, `ChannelMerger`, `DynamicsCompressor`,
  `Panner` (equal-power) y `Convolver`.
- `OfflineAudioContext` determinista: el mismo grafo da las mismas muestras en cualquier equipo, sin
  ruido anadido ni datos del hardware. `startRendering` por trozos de 32 768 tramas (una tarea cada uno),
  `suspend(t)`/`resume()`, `complete` y `statechange`.
- Politica de reproduccion automatica de Chrome: un `AudioContext` empieza `running` solo si el documento
  ya tuvo activacion del usuario; si no, `suspended` con el aviso de Chrome en la consola, y `resume()`
  queda pendiente hasta que arranca tras un gesto. `suspend()`, `close()` y `statechange`.
- Valores de Chrome en Windows: `sampleRate` 48 000 (o el de las opciones, 3 000 a 768 000),
  `baseLatency` 0,01, `outputLatency` 0, `destination.maxChannelCount` 2, `renderQuantumSize` 128.
- Salida: el contexto en marcha calcula 50 ms por delante del reloj y lo entrega al integrador
  (`Host::audio_open/audio_write/audio_pause/audio_close`). Sin salida (sin dispositivo o en pruebas)
  se calcula igual y se descarta: `currentTime`, `ended` y los analizadores se comportan igual.
- `decodeAudioData` (promesa y retrollamadas, el `ArrayBuffer` queda separado como en Chrome): WAV
  (PCM de 8, 16, 24 y 32 bits y coma flotante de 32 y 64), remuestreado a la frecuencia del contexto.
- Limites: 64 contextos vivos por ventana, 65 536 nodos por contexto, 256 MiB por `decodeAudioData`,
  2^28 muestras por `AudioBuffer`.

## Pendiente
- Salida real por el mezclador del navegador: el integrador aun no implementa `Host::audio_*`, asi
  que hoy no suena nada (el contexto avanza con su reloj y descarta lo calculado).
- `decodeAudioData` de MP3, AAC, Opus y Vorbis: necesita los decodificadores del proceso de medios
  (Media Foundation); hoy rechaza con `EncodingError`.
- `MediaElementAudioSourceNode` existe pero no lleva el sonido del elemento al grafo: el elemento sigue
  sonando por su cuenta y el nodo da silencio.
- `ScriptProcessorNode` existe (y `createScriptProcessor` valida como Chrome) pero no dispara
  `audioprocess` y da silencio. `AudioWorklet.addModule` rechaza con `AbortError` y `AudioWorkletNode`
  falla como con un procesador sin registrar.
- `createMediaStreamSource` y `createMediaStreamDestination`: sin `MediaStream`, fallan.
- `PannerNode` con `HRTF` usa equal-power. `playbackStats`, `onsinkchange` y dispositivos de salida
  (`setSinkId` solo acepta el predeterminado).
- `latencyHint` se valida pero no cambia `baseLatency`.
- Los nodos no se liberan del grafo cuando el script los suelta (sin finalizacion): cuentan para el limite
  de nodos hasta que se cierra el contexto.
