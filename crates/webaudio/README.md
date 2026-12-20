# rsm-webaudio

Motor DSP de la Web Audio API: grafo de nodos, AudioParam con su linea de tiempo de automatizacion,
mezcla de canales y los nodos de la especificacion, procesados en cuantos de 128 muestras. Es puro y
determinista: ni JS, ni sistema operativo, ni hilos, ni reloj, ni aleatoriedad; las mismas llamadas dan
las mismas muestras bit a bit. La API de JS vive en otro crate y usa este.

## Dependencias permitidas
Ninguna (solo `std`).

## Interfaz publica
- `Graph`: crear nodos (`create` con `NodeKind`), conectar y desconectar (a nodos y a parametros),
  configuracion de canales, AudioParam (`param_value`, `set_param_value`, `schedule`, `cancel`,
  `cancel_and_hold`, `set_automation_rate`), fuentes (`start`, `stop`, `take_ended`), ajustes de cada nodo y
  `render_quantum`, que devuelve los canales del destino.
- Tipos: `NodeKind`, `Automation`, `AutomationError`, `ChannelConfig`, `CountMode`, `Interpretation`,
  `AudioData`, `OscType`, `FilterType`, `Oversample`, `PannerSettings`, `PanningModel`, `DistanceModel`.
- `wav::decode` (RIFF/WAVE PCM u8/i16/i24/i32, float32/64, WAVE_FORMAT_EXTENSIBLE) y `resample` (sinc
  enventanada).
- Limites publicos: `MAX_NODES`, `MAX_CHANNELS`, `MAX_PORTS`, `MAX_EVENTS`, `MAX_DELAY_FRAMES`,
  `MAX_DELAY_SAMPLES`, `MAX_CONVOLVER_FRAMES`, `MAX_FFT_SIZE`, `MAX_COEFFICIENTS`, `MAX_IIR_COEFS`,
  `MAX_RESAMPLED_SAMPLES`, `wav::MAX_WAV_SAMPLES`.

Identificadores 0 y 1 reservados: `Graph::DESTINATION` y `Graph::LISTENER` (nodo oculto con los nueve
parametros del AudioListener). Indices de parametros por nodo: ver `NodeKind` y la tabla de `lib.rs`.

## Comportamiento frente a Chrome
- Orden de procesado por componentes fuertemente conexas (Tarjan iterativo). Como Chrome, una arista
  que entra en un DelayNode desde su propio ciclo lee la salida del cuanto anterior: el retardo del
  bucle es `delayTime + 128` muestras (la especificacion pide `max(delayTime, 128)`). Los ciclos sin
  DelayNode se silencian.
- Igual que Chrome (pruebas en `tests/chrome.rs`): AudioParam (todas las automatizaciones), inicio y fin
  de fuentes (redondeo hacia arriba, inicio subMuestra en AudioBufferSourceNode), AudioBufferSourceNode
  (velocidad, detune, bucles, offset, duration, buffers a otra frecuencia, extrapolacion tras la ultima
  muestra), Gain, Delay, StereoPanner, Biquad (formulas de la especificacion, coeficientes por muestra si
  hay automatizacion), IIR, WaveShaper sin sobremuestreo, mezcla de canales, Splitter/Merger, Analyser,
  Panner equalpower y convolucion sin normalizar.
- Aproximado:
  - Oscilador: tablas de banda limitada (3 por octava, sin interpolar entre tablas). El seno y el
    triangulo siguen a Chrome a 1e-5/1e-2; en cuadrada y diente de sierra el rizado de Gibbs cambia
    (Chrome usa menos armonicos), la energia queda dentro del 1 %.
  - DynamicsCompressor: estructura de la especificacion (detector, envolvente, ganancia de compensacion
    `(1/curva(1))^0.6`, pre-retardo de 6 ms); la forma de la rodilla, del detector y de la envolvente es
    propia. Con el caso habitual de huella (triangulo de 10 kHz, 4410 muestras) da 1932.04 frente a
    1079.89 de Chrome. `reduction` es la ganancia del compresor en dB, sin la compensacion.
  - Normalizacion del ConvolverNode: formula de la especificacion; Chrome da un 0.7 % mas.
  - WaveShaper con sobremuestreo: FIR de media banda de 31 coeficientes por etapa (x2, o dos etapas
    para x4); la latencia no coincide con la de Chrome.
- No implementado: HRTF (usa equalpower). Los nodos de `NodeKind::Silent` (ScriptProcessor,
  MediaElementSource, MediaStreamSource/Destination, AudioWorklet) solo dan silencio.

## Invariantes de seguridad
- Sin `unsafe`, sin panics con entradas hostiles (identificadores, indices, NaN e infinitos) y sin
  recursion: Tarjan y la linea de tiempo son iterativos.
- Memoria acotada por constantes: nodos por grafo, eventos por parametro, anillo de cada DelayNode,
  respuesta del ConvolverNode, tamano de FFT del analizador, coeficientes de PeriodicWave, puertos por
  nodo, muestras de `wav::decode` y de `resample`.
- Los valores no finitos de la automatizacion se descartan; el valor calculado de cada parametro se
  limita a su rango nominal y un NaN pasa al valor por defecto. Filtros, IIR y compresor limpian su
  estado de valores no finitos.

## Como probarlo
`cargo test -p rsm-webaudio`. Las referencias de `tests/chrome.rs` salen de Chrome 159 con
OfflineAudioContext (paginas locales); cada caso indica su tolerancia.

## Archivos clave
`src/lib.rs` (API), `src/graph.rs` (orden y render), `src/param.rs` (AudioParam), `src/mix.rs` (mezcla),
`src/source.rs` (fuentes), `src/filter.rs`, `src/effects.rs`, `src/analyser.rs`, `src/convolver.rs`,
`src/compressor.rs`, `src/wave.rs`, `src/wav.rs`, `src/resample.rs`.
