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
  `baseLatency` 0,01, `destination.maxChannelCount` 2, `renderQuantumSize` 128. `outputLatency` es 0 al
  arrancar y despues el adelanto medio de lo calculado sobre lo oido, en multiplos de 8 ms como Chrome sin
  permiso de microfono (aqui 0,040, como el Chrome 159 medido): lo fija el diseno, no el equipo.
- Hilo de audio (`rsm-webapi-audio`, `live.rs`): los contextos en marcha se calculan en un hilo aparte, asi
  que siguen sonando y su reloj avanzando con un `alert`, `confirm` o `prompt` abierto o durante un
  script largo (como en Chrome). Hay un hilo por proceso de renderizado (un proceso sirve a un solo
  sitio), no uno por documento: hasta 64 contextos por ventana harian muchas pilas para el mismo
  trabajo. Se crea con el primer contexto y duerme sin despertares si no hay ninguno en marcha; una
  pagina sin `AudioContext` no lo tiene. Como el del mezclador, va con prioridad `HIGHEST` dentro de su
  proceso, fuera de EcoQoS y en la tarea "Audio" de MMCSS (`rsm-sys`; en el renderer entra desde dentro
  del sandbox). Un renderer con alguna pagina sonando no pasa a segundo plano aunque este oculta.
- Cada contexto en tiempo real lleva dos grafos con las mismas llamadas: el de los scripts, que
  responde al momento (errores, `value` recien puesto, nodos nuevos) y no se calcula, y el que suena,
  que recibe cada llamada en cuanto se hace y la aplica antes del cuanto siguiente, como Chrome: no hay
  atomicidad por tarea, solo por llamada. Si junta mas de 65 536 llamadas o 32 MiB en curvas, muestras y
  respuestas sin aplicar, las aplica el hilo de los scripts. Los parametros, los analizadores y
  `reduction` se leen del que suena. La memoria de los dos cuenta en el tope de la pagina (las muestras
  compartidas, una vez).
- Reloj, como en Chrome 159 (medido): `currentTime` es la trama que se calcula a continuacion, avanza
  dentro de una tarea (un `while (ctx.currentTime < t)` termina, tambien nada mas crear el contexto) y
  `start(ctx.currentTime)` suena alli aunque la tarea siga. `ended` sale cuando se calcula el final.
  `getOutputTimestamp` da lo que ya se oye, unos 50 ms por detras, y lo conserva en pausa.
- Salida: el contexto en marcha calcula 50 ms por delante del reloj y el hilo lo escribe en el anillo del
  mezclador (`Host::audio_open`, `audio_stream`, `audio_pause`, `audio_close`). Sin salida (sin
  dispositivo) se calcula igual y se descarta: `currentTime`, `ended` y los analizadores se comportan
  igual. Con salida que da su posicion, lo oido es lo que dice el dispositivo (mas lo que no cupo), y
  no se calcula mas de 100 ms por delante de eso. Un integrador sin hilo
  (`Host::audio_thread` devuelve `None`; pruebas con reloj propio) calcula en el hilo de los scripts a
  golpe de temporizador, con `audio_write` y `audio_position`.
- Medido (mezclador con sumidero nulo, 10 s, equipo de 16 nucleos): 35 ms de media por delante de lo que
  suena y ningun corte, en reposo y con los 16 nucleos ocupados. Con 40 ms de adelanto ya hay cortes
  con la CPU ocupada (6 en 10 s) y con 30 ms, cientos; sin subir la prioridad del hilo, de 1 a 5 cortes
  de 10 ms incluso en reposo. Chrome 159 en la misma maquina: `baseLatency` 0,01, `outputLatency`
  0,040 a 0,048, `playbackStats.averageLatency` 0,048 y ningun corte en los dos casos.
- En el motor (`rsm-engine`, `webaudio.rs`) cada salida es un reproductor mas, con un numero del
  mismo espacio que los de `<video>`: `AudioOpen { player, sample_rate }` al navegador, que responde
  con `MediaEvent::Control` (bloque de control de solo lectura, con el reloj) y
  `MediaEvent::AudioRing` (anillo `rsm_media::shared` que escribe el renderer, en estereo: mono se
  duplica y de mas de dos canales quedan los dos primeros). `resume`/`suspend` son
  `MediaCommand::Play`/`Pause`; `close`, `MediaClose`. Hasta que llega el anillo no se acepta nada
  y el contexto sigue con su reloj. Al destruirse el documento (navegacion o reinicio por un
  `<meta charset>` tardio) el motor suelta todas sus salidas y manda `MediaClose` por cada una; desde
  ahi no abre mas (tampoco desde `pagehide` o `unload`). Una pagina con una salida abierta no entra
  en la cache de ida y vuelta.
- En el navegador (`rsm-host`, `MediaHub::open_audio`) cada salida es una voz del mezclador, como las
  de `<video>`: el navegador crea el bloque de control (compartido solo con el renderer de la pagina,
  de solo lectura) y el anillo (solo con ese renderer, de lectura y escritura; un cuarto de segundo,
  entre 4096 y 262 144 tramas), y suena por el dispositivo o, en pruebas, por el sumidero nulo. Tope
  de 16 salidas por pagina: las demas no reciben anillo y su contexto sigue con su reloj, sin sonar.
  `Play`/`Pause`, `MediaClose`, el silencio de la pestana y el indicador de sonido van a esa voz; el
  cambio de documento, el cierre de la pagina y el fin del renderer la cierran. La voz no se cierra ni
  espera a juntar datos al quedarse sin ellos: suena lo que haya, y su reloj cuenta solo lo que sono.
  De la cabecera del anillo (la escribe la pagina) solo vale donde empezar a leer, acotado a lo
  escrito: la frecuencia es la de la apertura y el tiempo no salta. Fuera de 8000 a 192 000 Hz el
  dispositivo se abre en el extremo mas cercano y la voz convierte por interpolacion lineal.
- `ScriptProcessorNode`, como Chrome 159 (medido sin ventana): un `audioprocess` por bloque en el hilo
  de la pagina, con los mismos dos `AudioBuffer` cada vez (entrada copiada, salida a cero). Lo escrito
  (tambien desde las microtareas del evento) suena dos bloques despues de entrar; `bufferSize` 0 es
  2048 en tiempo real y 256 sin conexion. Solo hay eventos si la salida llega al destino o a un
  `AnalyserNode` sin salidas conectadas; con la entrada conectada y la salida suelta, o con 0 canales
  de salida (que ademas no se puede conectar), no. `playbackTime` es cuando sonara; sin conexion,
  como Chrome, `currentTime` del evento mas el bloque (un cuanto antes de cuando suena).
  - Sin conexion el calculo para en cada bloque lleno y sigue cuando el evento ha terminado:
    determinista.
  - En marcha, el grafo no llama a nadie (`webaudio/src/script.rs`): deja el bloque en una cola (4 como
    mucho por nodo; se pierde el mas antiguo) y el hilo de audio avisa al bucle de la pagina
    (`ThreadServices::wake`), que lo entrega por un temporizador interno, sin el freno de las pestanas
    ocultas. El hilo no espera nunca: deja de adelantarse mientras falta una respuesta y, a menos de
    10 ms de quedarse sin audio, sigue; ese hueco es silencio. Mientras espera mira cada 1 ms si llego la
    respuesta. Con la pagina ocupada se oye silencio,
    como en Chrome.
  - Coste (release, 2 canales): 0,05 % de un nucleo mas en el calculo con bloques de 256 (0,3 s por cada
    600 s de audio) y 18 KiB por nodo (233 KiB con 4096; hasta 15 MiB con 16 384 y 32 canales, que
    cuentan en los 512 MiB). Sin nodos de estos no cuesta nada.
- `decodeAudioData` (promesa y retrollamadas, el `ArrayBuffer` queda separado como en Chrome): WAV
  (PCM de 8, 16, 24 y 32 bits y coma flotante de 32 y 64) y Opus en WebM/Matroska y en Ogg, con
  decodificadores propios (`rsm-codecs`, demultiplexores `rsm-media::webm` y `rsm-media::ogg`),
  remuestreado a la frecuencia del contexto. Opus: la primera pista de audio; sin las muestras de
  relleno del principio (en WebM, como Chrome, el mayor entre `CodecDelay` redondeado a la unidad de
  tiempo del archivo, 6,5 ms con la de 1 ms son 7 ms, y el `pre-skip` de `OpusHead`; en Ogg, el
  `pre-skip`) ni las del final (`DiscardPadding` de WebM, posicion de granulo de la pagina final de
  Ogg); hasta 8 canales, los de la familia 1 en el orden de Web Audio (L, R, C, LFE, traseros,
  laterales), y no mas flujos que canales (ningun archivo real los tiene; cada flujo cuesta su estado). Un paquete o un
  trozo de contenedor que no se puede leer acaba la decodificacion con lo que haya (sin nada,
  `EncodingError`). En Ogg, las paginas con CRC mal se saltan y un paquete que pierde un trozo se
  descarta; no se recorta el principio por la posicion de granulo de la primera pagina (flujos que
  no empiezan en 0) y los flujos encadenados acaban en el primero.
- `decodeAudioData` de Opus en MP4 no fragmentado (`rsm-media::mp4`: la primera pista de audio,
  sus tablas leidas del archivo sin copiarlas). Como Chrome, de lo decodificado queda la ventana de
  la primera edicion con contenido de la lista de edicion (`media_time` y su duracion) y de ella se
  quita el `pre-skip` de `dOps`; sin lista, todo menos el `pre-skip`. Medido con Chrome 159 sobre
  MP4 propios de 200 paquetes de 960 muestras (la misma longitud y las mismas muestras, a -100 dB):

  | `pre-skip` | Lista de edicion | Chrome | RSmium |
  |---|---|---|---|
  | 312 | ninguna | 191 688 | 191 688 |
  | 312 | `media_time` 312, 191 688 | 191 376 | 191 376 |
  | 312 | `media_time` 312, 190 688 | 190 376 | 190 376 |
  | 312 | `media_time` 0, 192 000 | 191 688 | 191 688 |
  | 0 | `media_time` 500, 191 500 | 191 500 | 191 500 |
  | 0 | ninguna | 192 000 | 192 000 |

  Unas tablas que repiten la misma posicion no dan mas muestras que bytes tiene el archivo. Las
  ediciones vacias del principio no cuentan, una duracion de cero llega hasta el final y los
  tiempos pasan a 48 kHz hacia abajo. No se admiten aun MP3 en MP4 ni el MP4
  fragmentado en `decodeAudioData`.
- AAC-LC con decodificador propio (`rsm-codecs::aac`, MP4 y ADTS; interruptor `decode::OWN_AAC`).
  `<video>` y MSE no cambian: siguen con el de Windows.
  - AAC-LC de 1024 muestras, mono, estereo y hasta 7.1 (`channelConfiguration` 1 a 7 o
    `program_config_element`), todas las ventanas, pulsos, TNS, M/S, intensidad y PNS. HE-AAC
    (SBR, PS), declarado o hallado en el flujo, da `EncodingError` en vez de sonar a media banda.
  - Recorte como Chrome, medido: en ADTS nada; en MP4, la primera edicion no vacia de la lista, el
    retraso y el relleno de `iTunSMPB` y la duracion de `stts`. Una trama rota acaba la
    decodificacion y se queda lo decodificado; si es la primera, `EncodingError`.
  - Contrastado con Chrome en flujos sinteticos de cada herramienta (mas de 100 dB; en PNS cada uno
    pone su ruido, con la misma energia) y con el decodificador de Windows en archivos de su
    codificador (135 dB en las bandas sin ruido). Vectores de conformidad AAC-LC sin PNS, a mano:
    a 2 pasos de 16 bits como mucho.
  - No se admite: elementos de acoplamiento (CCE; los vectores al07 y al15 los usan), tramas de
    960, frecuencia explicita, `channelConfiguration` de 8 en adelante, mas de 8 canales, PCE con
    dos canales sueltos en los lados o detras, otros tipos de objeto (Main, LTP, ER) y el MP4
    fragmentado.
  - Difiere de Chrome: una edicion de duracion cero llega hasta el final (Chrome recorta a la
    frontera de la trama); solo cuenta la primera edicion no vacia (Chrome encadena la segunda);
    una lista solo con ediciones vacias, o que empieza pasado el final, no falla; un SCE donde la
    configuracion dice estereo es un error (Chrome lo toma como el canal izquierdo); en un PCE con
    la extension de alturas en su comentario no se miran las alturas y el orden de los canales puede
    no ser el de Chrome.
  - Medido (600 s de audio, decodificador solo, `--example medir_aac`): 0,7 s de CPU en estereo a
    48 kHz (Windows, 1,7 a 2,4 s), 0,33 s en mono a 44,1 (Windows, 1,3 s) y 1,4 s en 5.1
    (Windows, 2,6 s); monton propio de 123 a 197 KiB (Windows: unos 10 MiB residentes mas).
  - Entrada hostil: la cola de TNS se corta a cero bajo 1e-20 (en subnormales una trama costaba
    unas 17 veces mas); en un `FIL` se busca SBR tambien detras de DRC y de datos auxiliares; lo
    que declaran las tablas reserva como mucho 64 muestras (32 tramas en estereo) por byte.
  - `decodeAudioData` entero (release, contexto a 48 kHz, 600 s en estereo): M4A a 48 kHz, 0,9 s
    de CPU en unas 940 tareas de 0,9 ms de mediana (peor 6 a 18 ms) y un pico de 221 MiB (la salida
    son 220); ADTS a 44,1 kHz, remuestreando, 1,7 s en 2600 tareas de 0,6 ms, dos de 40 a 50 ms y
    261 MiB de pico. 5.1 (150 s): 0,45 s, 722 tareas (peor 3 ms), 166 MiB. Entre tarea y tarea
    corren los temporizadores de la pagina.
- `decodeAudioData` de MP3 (capa III: MPEG-1, MPEG-2 y MPEG-2.5, `rsm-codecs::mp3` con
  `rsm-media::mp3`), a la frecuencia del archivo: la etiqueta ID3v2 del principio y la ID3v1 del
  final se saltan, hacen falta dos tramas seguidas que cuadren para reconocerlo, y se quitan las
  muestras que diga la etiqueta de LAME (`retraso + 529` al principio, `relleno - 529` al final) o
  `iTunSMPB` (su retraso al principio, y se deja su longitud), como Chrome; sin ellas, nada. Como
  Chrome, una cabecera Xing sin numero de tramas ni de bytes no cuenta: su trama es audio (en
  silencio) y de LAME solo se quita lo del principio; si lo que se quita no deja nada,
  `EncodingError`. Formato libre (sin tasa en la cabecera): no se admite (Chrome si). Una
  trama que no se puede decodificar se salta; tras basura entre tramas se olvida el deposito de
  bits (las que lo pidan salen en silencio); si los canales cambian a mitad se acaba con lo que haya.
  Comprobado contra Chrome (`decodeAudioData`, flujos sinteticos que recorren toda la sintaxis): a
  menos de 0,01 pasos de 16 bits. Donde la norma o Media Foundation hacen otra cosa, como Chrome: la
  banda 21 (y la corta 12) usa la posicion de intensidad de la anterior; en MPEG-2 todas las
  posiciones de intensidad valen (la norma da por no valida la mas alta); el estereo se aplica
  antes de reordenar los bloques cortos (con tipos de bloque distintos en los dos canales cambia el
  resultado); las regiones de Huffman que pasan de las bandas acaban en la ultima. Diferencia con
  Chrome: los bloques mixtos de MPEG-1 y MPEG-2 (a 8 kHz coinciden) se decodifican como dice la
  norma y como Media Foundation; Chrome da silencio o ruido saturado en su parte corta. Ningun
  codificador conocido los usa. La sintesis usa una DCT rapida de 32 y las IMDCT, DCT-IV por una
  DFT de 9 (o de 3); las subbandas a cero no se transforman. Tres minutos de estereo a 128 kb/s, en
  unos 0,19 s de CPU (Chrome, unos 0,34 s en la misma maquina).
- `decodeAudioData` de FLAC (`rsm-codecs::flac`, RFC 9639): archivo `.flac` (tambien tras una
  etiqueta ID3v2), en Ogg y en WebM/Matroska (`A_FLAC`), de 4 a 32 bits y hasta 8 canales, a la
  frecuencia del archivo. Como Chrome: hasta 16 bits las muestras se llevan a 16 y pasan a `[-1, 1]`
  como en un WAV (los positivos entre 32 767, los negativos entre 32 768); no se recorta nada (ni con el total de `STREAMINFO` ni con la
  posicion de granulo de Ogg); en un `.flac` una trama rota (CRC-8 o CRC-16 mal, o que no cuadra
  con `STREAMINFO` en canales, frecuencia o tamano de bloque) se salta buscando la siguiente
  cabecera; en Ogg y WebM un CRC-16 mal no impide usar la trama, y una trama que no se puede leer
  se salta; en Ogg hace falta la version 1 de la correspondencia y `VORBIS_COMMENT` tras la primera
  cabecera; metadatos sin su ultimo bloque, error. Comprobado contra Chrome (`decodeAudioData` de
  archivos hechos a mano) y contra Media Foundation. Diferencia con Chrome: una trama con otros bits
  por muestra que `STREAMINFO` se salta (Chrome la decodifica).
- `decodeAudioData` de Vorbis (`rsm-codecs::vorbis`, especificacion de Xiph): en Ogg y en
  WebM/Matroska (`A_VORBIS`, cabeceras con el encaje de Xiph en `CodecPrivate`), hasta 8 canales
  y 655 350 Hz (como FLAC),
  a la frecuencia y con los canales de la cabecera (no los de la pista), en el orden de Chrome (el de
  Opus). Como Chrome: en Ogg, si la primera posicion de granulo es menor que lo decodificado hasta
  ella se quita del principio la diferencia (una mayor no cambia nada), y la ultima quita del final
  lo que sobre, como mucho el ultimo paquete; en WebM, `CodecDelay` y `DiscardPadding` redondeados
  a la muestra a la frecuencia del flujo (sin pasar por la escala de tiempo, al contrario que Opus);
  un paquete que no se puede decodificar se salta y uno cortado da lo que se pueda leer. Comprobado
  contra Chrome con archivos reales (diferencia maxima 8e-7) y con flujos al azar que recorren toda
  la sintaxis. Donde Chrome se aparta de la norma, se hace como Chrome: los libros de codigos tienen
  que formar un arbol completo (una sola entrada usada, solo de longitud 1); el desacoplamiento va
  del primer paso al ultimo; y en los residuos solo se leen vectores enteros (si la particion no es
  multiplo de las dimensiones del libro, lo que sobra queda a cero). Diferencias con Chrome: como libvorbis, un
  residuo cuyo libro de clases no cabe (`clasificaciones^dimensiones` mayor que sus entradas) hace
  la configuracion no valida (no se ha medido que hace Chrome); un paquete vacio se salta (Chrome acaba la decodificacion en el segundo); el suelo 0 con curvas casi
  singulares (valores de mas de 1e7, que ningun codificador da) difiere hasta un 1 % relativo; con
  un desbordamiento los dos dan valores no finitos; y en WebM Chrome rechaza algunas
  configuraciones validas que aqui se decodifican (las de libvorbis las acepta). Con dos de los
  flujos al azar Chrome no acaba nunca (`decodeAudioData` no responde); aqui decodifican con su
  trabajo contado.
- CPU de `decodeAudioData` con archivos propios de estereo de unos tres minutos (FLAC y Vorbis a
  44,1 kHz, 196 s; Opus a 48 kHz, 180 s), a la frecuencia del archivo (mediana de 10 rondas de 10
  decodificaciones alternadas con Chrome en un equipo compartido y cargado; las cifras absolutas
  cambian con la carga y en Opus la razon por ronda va de 0,76 a 1,11, asi que los dos estan a la
  par):

  | Formato | Chrome, ms | RSmium, ms | RSmium, segundos de CPU por hora de audio |
  |---|---|---|---|
  | FLAC | 269 | 128 | 2,4 |
  | Vorbis en Ogg | 311 | 179 | 3,3 |
  | Opus en Ogg | 495 | 464 | 9,3 |

  Lo que mas pesa: en Opus, la decodificacion PVQ y el reparto de las bandas de CELT; en Vorbis, la
  MDCT inversa y la curva del suelo; en FLAC, la prediccion lineal y los residuos Rice. Las FFT de
  Opus y Vorbis y el filtro de peine usan AVX2 si la CPU lo tiene, con las mismas muestras bit a
  bit que sin el.
- Limites: 64 contextos vivos por ventana, 65 536 nodos por contexto, 4096 conexiones por entrada o
  parametro (las demas se ignoran; Chrome no tiene tope), 256 MiB por `decodeAudioData` (WAV de 3000
  a 768 000 Hz), 2^28 muestras por `AudioBuffer`, y 512 MiB de memoria propia por pagina: los nodos
  (sus buses, parametros con sus eventos, analizadores, curvas, convolvers), las muestras que usan
  (una copia por `AudioBuffer` aunque la usen muchos; la tabla que las comparte no las retiene: la
  copia que ya no usa ningun nodo, como la de un `ConvolverNode` tras calcular su respuesta, se
  suelta), las conexiones, las formas de onda (una por `PeriodicWave`,
  compartida por sus osciladores; las integradas, una por contexto), las lineas de retardo y los
  pre-retardos del compresor (contados con dos canales al crearlos) y las decodificaciones en curso.
  Crear o configurar lo que no cabe da `NotSupportedError` (en `decodeAudioData`, `EncodingError`);
  los eventos de automatizacion y las conexiones que no caben se ignoran. Al calcular, lo que crecen
  buses, lineas de retardo y el estado por canal de WaveShaper (sobremuestreo), IIRFilter y
  BiquadFilter (hasta 32 canales) sale del mismo tope: sin margen no crecen y esos canales suenan a
  silencio. El convolver reserva al asignar la respuesta todo lo que usara (lineas de retardo de
  dos entradas incluidas), y el canal de sobra de cada bus cuenta desde que se crea. Las lineas de retardo y los compresores dejan siempre 8 MiB del margen para los buses. Chrome no tiene este tope (solo el de la memoria del proceso).
- Cada grafo lleva su cuenta de memoria al dia (vuelve a contar solo los nodos que cambian), asi
  que comprobar el tope no cuesta lo que mide el grafo.
- El calculo va acotado por vuelta del hilo de audio (cada 5 ms; en tiempo real) o por tarea (sin
  conexion, en el hilo de los scripts): en tiempo real, 0,1 s de audio y 2^22
  unidades de trabajo por contexto como mucho (una por muestra de cada canal que entra o sale de un nodo, de cada
  parametro y de cada canal de cada conexion que se mezcla; por muestra de salida, ademas, un IIR
  cuenta sus coeficientes, un WaveShaper con sobremuestreo sus pasos por los filtros (4 x 31 con x2,
  12 x 31 con x4) y un biquad automatizado 64 por sus coeficientes; en los convolvers, sus
  operaciones; unos 10 ms con un grafo corriente). Nunca menos de un cuanto por tarea: un cuanto muy
  caro (cientos de miles de conexiones, decenas de WaveShaper x4 de 32 canales) ocupa su tarea
  entera, como en Chrome ocupa su hilo de audio. Si una vuelta del hilo de audio tarda mas de 5 ms,
  duerme despues lo que tardo: un grafo hostil no pasa de medio nucleo (Chrome no tiene tope: ocupa uno
  entero con la prioridad de tiempo real y suena a cortes). El hilo deja un contexto al cerrarse, o al
  irse su documento o su renderer. Un retraso de
  hasta 2 s se recupera en las vueltas siguientes; uno mayor queda como hueco. Sin conexion, trozos
  de 32 768 tramas con el mismo presupuesto. Se cuenta trabajo y no tiempo: no depende de la
  maquina. `decodeAudioData` decodifica el audio comprimido por pasos de 2^17 unidades: muestras de
  salida y de cada canal de cada flujo decodificado, bytes leidos, bytes comprobados con el CRC de
  Ogg (tambien los de paginas falsas) y elementos de WebM recorridos (unos 3 ms de media de Opus
  estereo, 6 ms de ocho flujos acoplados; en MP3, dos unidades por muestra y canal, y 64 KiB por
  cada busqueda de trama tras basura; en FLAC, `1 + orden / 16` por muestra de cada subtrama
  empezada, salga bien o no (un LPC de orden 32 cuesta unas cuatro veces una literal), y los bytes
  recorridos al buscar la siguiente; en Vorbis, una por muestra de cada canal del bloque y por paso
  de acoplamiento con canales en uso, una por palabra de codigo leida (las largas se buscan por
  biseccion), una por cada cuatro valores de residuo de cada particion leida, dos por linea y una
  por cada ocho coeficientes en el suelo 0, y una por cada 16 bytes de configuracion al crearla) y remuestrea por pasos de 2^20 productos
  (ver el remuestreo, abajo), cada uno en su tarea. El audio comprimido va directamente a los bytes de
  los canales de la `AudioBuffer`, reservados de una vez con la longitud que diga el archivo
  (`STREAMINFO` de FLAC, la duracion de WebM, la ultima posicion de granulo de Ogg, LAME o Xing, o
  en un MP3 sin ellos la primera trama por el numero de tramas que caben), como mucho 256 tramas
  por byte del archivo (de entrada y, remuestreadas, de salida) y nunca mas que el margen; sin longitud, o si no basta, crece (doblando, o
  un cuarto mas pasada la longitud; si eso no cabe, la mitad del margen que quede o lo justo, si es
  mas, para no copiar la salida entera en cada paquete) solo dentro de la memoria propia de la
  pagina, con el estado de los decodificadores. A otra frecuencia se remuestrea mientras se
  decodifica (de la entrada solo queda la ventana del nucleo; lo que el final de un MP3 o la primera
  posicion de granulo de Vorbis aun pueden quitar no se remuestrea antes de saberse), con el mismo
  resultado bit a bit. Lo mas que ocupa es la salida (tres minutos de estereo: 61 MB, como la
  `AudioBuffer`; Chrome, unos 130). Al acabar, los canales pasan a JS uno a uno (hoy con una copia
  de cada uno: hasta un canal de mas). Pendiente: calcular fuera del hilo de la pagina (con el
  anillo del mezclador); el WAV sigue con su copia decodificada y la de la `AudioBuffer`.
- Remuestreo (`decodeAudioData`, y respuestas de `ConvolverNode` a otra frecuencia): sinc
  enventanado (Blackman) de 15 muestras de semiancho en la senal mas lenta, con el corte a 0,9 de
  Nyquist, como el de Chrome; nucleos por fase en `f32` y productos en `f32` en un orden fijo
  (determinista). Con una relacion racional de denominador pequeno (44,1 a 48 kHz son 160/147),
  un nucleo exacto por fase; con otra, 64 a 1024 fases por muestra e interpolacion lineal entre
  las dos mas cercanas. La longitud es la de Chrome, `floor(len / (from / to))` (48 000 tramas de
  48 a 44,1 kHz dan 44 099). Respuesta a tonos (medida en `decodeAudioData`), respecto de Nyquist de
  la senal mas lenta:

  | Frecuencia | Chrome | RSmium |
  |---|---|---|
  | 0,5 | 0,00 dB | 0,00 dB |
  | 0,8 | -0,34 dB (-0,48 al bajar) | -0,44 dB |
  | 0,9 | -6,03 dB | -6,02 dB |
  | 0,95 | -14,1 dB (-13,3 al bajar) | -13,5 dB |
  | 0,98 | -21,7 dB (-19,8 al bajar) | -20,3 dB |
  | 1,02 (al bajar) | -32,5 dB | -33,4 dB |
  | 1,05 (al bajar) | -46,7 dB | -48,4 dB |

  Con una senal de prueba (tonos, un barrido y un impulso), la diferencia con Chrome es de -83 dB
  (RMS, respecto de la senal) de 44,1 a 48 kHz y de 48 a 44,1, y de -54 dB de 22,05 a 48 kHz.
  Tres minutos de estereo de 44,1 a 48 kHz se remuestrean en unos 0,14 s de CPU (antes, 3,4 s).
  Los nucleos ocupan como mucho 8 MiB (entre las frecuencias de un contexto y las de un archivo,
  menos de 2): bajar mas de unas mil veces con frecuencias sin relacion entera pequena no se
  remuestrea (la `AudioBuffer` queda a la frecuencia del archivo; Chrome si remuestrea).
- `ConvolverNode`: particiones crecientes (de un cuanto a 2^15 tramas), sin latencia; espectros en
  `f32`. El trabajo de cada bloque (FFT y productos) se reparte entre los cuantos de ese bloque: sin
  picos cada 2^15 tramas.
- Un `OfflineAudioContext` terminado conserva su grafo como Chrome (`reduction` del compresor y los
  analizadores dan lo del final del calculo), pero solo los 8 ultimos de la pagina, fuera del tope
  de 64 contextos y dentro de los 512 MiB. Con uno mas antiguo, `reduction` da 0 y los analizadores
  no tocan el array (en Chrome dura lo que duren los nodos).
- Automatizacion de `AudioParam`: hasta 65 536 eventos por parametro (los demas se ignoran; Chrome no
  tiene tope); programarlos en cualquier orden cuesta `log n` cada uno.
- Los primordiales de `audio.js` se capturan al crear la ventana (`audio_boot.js`): lo que la
  pagina cambie despues en los globales no le afecta.

## Pendiente
- Un contexto creado y arrancado en la misma tarea que abre un dialogo no suena hasta que se cierra: la
  salida se pide al acabar la tarea.
- Lo que cuenta para no bajar la prioridad es que la pagina suene (energia en la salida, con 2 s de
  margen); un contexto en marcha que solo da silencio no la mantiene.
- Sin hilo de audio (integradores con reloj propio) el reloj solo avanza si avanza el del `Host`.
- `decodeAudioData` de MP3 en MP4 y de HE-AAC: faltan (rechazan con `EncodingError`).
- La longitud de un ADTS se estima con su primera trama: si es mas larga que la media, la salida
  crece a pasos y copiarla cuesta decenas de ms en una tarea (archivos de minutos).
- `MediaElementAudioSourceNode` existe pero no lleva el sonido del elemento al grafo: el elemento sigue
  sonando por su cuenta y el nodo da silencio.
- `AudioWorklet.addModule` rechaza con `AbortError` y `AudioWorkletNode` falla como con un procesador
  sin registrar. (Chrome ejecuta el JavaScript del procesador en el hilo de audio; aqui no se ejecuta.)
- `createMediaStreamSource` y `createMediaStreamDestination` solo valen donde hay `MediaStream` (por
  ahora, con el microfono de mentira del modo de prueba); sin el, la primera da `TypeError` y la segunda
  `NotSupportedError`. La fuente toma la primera pista de audio al crearse (lo que se anada o quite
  despues no cuenta) y junta 20 ms antes de sonar.
- `DynamicsCompressorNode` no da las muestras de Chrome (y por eso tampoco su huella de audio). La
  especificacion fija la estructura (pre-retardo de 6 ms, `[[detector average]]`, `[[compressor gain]]`,
  makeup `(1/curva(1))^0.6`) y deja al navegador la forma de la rodilla, la curva del detector y la de
  la envolvente. Medido contra Chrome 159 (`cargo run --release -p rsm-webaudio --example medir_compresor`):
  - Curva estatica (continua de -60 a +12 dB, y con otros `threshold`/`knee`/`ratio`): a menos del
    0,03 %, salvo con `ratio` 1 (Chrome sigue comprimiendo un poco: ganancia 1,026 a -60 dB).
  - Dinamica: Chrome cae mucho al empezar (ganancia 0,24 a los 6 ms con `attack` 0,003 frente a 0,495
    del regimen) y se recupera en unos 10 000 cuadros; su liberacion depende de `release` de forma
    adaptativa. La nuestra (detector instantaneo, ataque y liberacion exponenciales) no cae.
  - Huella (triangulo de 10 kHz, 4410 cuadros): 1932,04 frente a 1079,888 (+79 %). Un modelo ajustado a
    las medidas de Chrome (detector lento y mas rapido cuanto mas se comprime) la deja en 1146,7
    (+6,2 %), pero no la iguala y su detector decrece con la atenuacion (la especificacion pide que
    crezca). Igualarla al bit exigiria reproducir el codigo de Chromium (regla 1): pendiente de decision.
- `PannerNode` con `HRTF` usa equal-power. `playbackStats`, `onsinkchange` y dispositivos de salida
  (`setSinkId` solo acepta el predeterminado).
- `latencyHint` se valida pero no cambia `baseLatency`.
- Los nodos no se liberan del grafo cuando el script los suelta (sin finalizacion): cuentan para el limite
  de nodos hasta que se cierra el contexto.
