# Medios

**Resumen:** Estado de `<audio>` y `<video>`, detección de formatos, MP4 fragmentado para MSE, conversión de color, composición bajo la página y memoria compartida de los reproductores.

`<audio>`, `<video>` y `Audio()` con descarga progresiva, búsqueda, controles nativos (ratón, teclado y pantalla completa),
indicador de sonido y silencio por pestaña. Los códecs son los de Windows; `canPlayType` responde según lo que un proceso de
medios consigue crear de verdad al arrancar. En un Windows 11 con las extensiones VP9, AV1 y Web Media instaladas:

| | Se reproduce |
|---|---|
| MP4 | H.264, AAC, MP3 |
| WebM | VP8, VP9, Opus: solo si el usuario activa «Permitir vídeo WebM/VP9 con un aislamiento menor» (apagado por defecto) |
| Sueltos | MP3, AAC (ADTS), WAV, FLAC |
| Solo con GPU | HEVC (`hvc1`/`hev1`, Main; Main 10 sin probar con un vídeo real) en MP4: decodificado por DXVA en el proceso de GPU con un analizador propio (`rsm-media::hevc`); nunca por software. `canPlayType` y `MediaSource.isTypeSupported` lo anuncian solo si el proceso de GPU lo decodifica, y no en incógnito |
| No | AV1, Vorbis, Ogg, HLS, DASH |

Aislamiento del proceso que decodifica, comprobado con un hijo real tras decodificar un vídeo: sin red (tampoco loopback), sin
leer ni listar archivos del usuario, sin crear procesos, sin win32k, sin código dinámico y solo con binarios de Microsoft.
Relajaciones respecto al renderer, todas en `sandbox::media_config`:
- Ambos perfiles: capacidad `registryRead` (lectura del registro de la máquina). Sin ella `MFStartup` devuelve `E_NOTIMPL`.
- Solo el estricto (el LPAC): capacidad `lpacAppExperience`. Sin ella cada salto del lector de Media Foundation
  (`SetCurrentPosition`) gastaba 270-345 ms de CPU, unos 200 ms en el núcleo, con los datos ya en memoria. El póster de
  WhatsApp, que salta antes de reproducir, tardaba por eso; sin LPAC, o con LPAC y esta capacidad, el salto baja a menos
  de 1 ms. Con el clip de prueba del navegador, el primer salto pasa de 550-650 ms a 28 ms, y el segundo de 290-360 ms a
  14 ms (Chrome: 60-87 ms con el medio ya abierto). Ninguna otra capacidad LPAC probada sola lo arregla (`lpacMedia`,
  `lpacCom`, `lpacPnPNotifications`, `lpacServicesManagement`, `lpacInstrumentation`). Tampoco quitar mitigaciones de creación
  ni la prioridad. Es una capacidad del sistema que Chromium también da a su proceso de Media Foundation (`kMediaFoundationCdm`
  en `sandbox/policy/win/sandbox_win.cc`, junto a otras diez). Microsoft no documenta qué abre. Lo que se sabe en público:
  su SID figura en las ACL de estados WNF del ciclo de vida de las aplicaciones (arranque de aplicaciones, ahorro de energía)
  y en los permisos de algunas clases COM/WinRT. No se ha identificado qué objeto toca el salto; por el gasto en el núcleo
  parece un acceso denegado que se reintenta. La prueba `decodes_inside_the_media_sandbox` comprueba que con ella siguen
  bloqueados la red, los archivos, el registro del usuario y los procesos hijos, y que 8 saltos gastan menos de 800 ms de
  CPU (sin la capacidad pasan de 2 s). El proceso de GPU no la lleva (prueba `only_the_strict_media_profile_gets_app_experience`).
- Solo el de extensiones (WebM): AppContainer sin privilegios reducidos y token sin listas restrictivas. **Ese proceso puede
  leer el registro del usuario**, aunque no tiene por dónde sacarlo salvo el canal con el navegador. Por eso está apagado
  por defecto, tras un ajuste de Configuración > Privacidad y seguridad. Apagado, `canPlayType` responde vacío para WebM, los
  elementos reciben «fuente no admitida» y el navegador se niega a lanzar ese perfil lo pida quien lo pida (hay una prueba);
  al apagarlo, los procesos que hubiera mueren en el acto.

Cifras en release, vídeo H.264 de 1080p a 30 fps y 8 Mb/s en bucle y en silencio, en % de un núcleo: 65-84 % en total
(decodificación 26-41 %, renderer 30-32 %, navegador 9-11 %) y 220-225 MB de memoria privada; tras componer el vídeo en el
navegador, 51 % de mediana (decodificación 28 %, navegador 23 %, renderer 0 %) y 203 MB. Chrome sin ventana, con el mismo
vídeo: 20 % y 392 MB con aceleración; 41 % y 231 MB con todo por software. Sin ventana Chrome no presenta en pantalla, así
que la comparación le favorece algo.

Tras reducir la CPU (medianas de 3, en la misma sesión y con el equipo igual de cargado por otros procesos): RSmium 37 %
(decodificación 27 %, navegador 10 %, renderer 0 %) y 139 MB; Chrome sin ventana y todo por software (`--disable-gpu`,
`--disable-accelerated-video-decode`, `--disable-gpu-compositing`, perfil temporal, sin audio) 39 % y 293 MB. Con el equipo
tranquilo Chrome bajó a 33 %; el ruido entre tandas es de varios puntos. Lo que cambió:
- El decodificador H.264 usaba un hilo por procesador lógico (16): coordinarlos costaba casi tanto como decodificar. Ahora
  2, 4 u 8 según el tamaño (los escalones de Chrome con FFmpeg): de 6,5 a 4,1 s de CPU por 900 fotogramas 1080p, y 60 MB
  menos. `cargo run --release -p rsmium --example medir_decodificacion` lo mide aislado.
- El navegador convierte cada fila directamente en la superficie de la ventana, sin filas intermedias, y solo mezcla la
  página en los bloques de 64 píxeles donde pinta algo (una barra de desplazamiento tapaba el vídeo y obligaba a mezclar
  filas enteras); dónde tapa se averigua una vez por fila y se olvida cuando la página la repinta.
- Pedir un repintado invalidaba la ventana entera, así que cada fotograma copiaba primero la superficie completa anterior.
- Un fotograma de vídeo que llegaba mientras la ventana tardaba en pintar volvía a componer la misma zona una vez por aviso.
- Queda en el navegador la conversión de color (unos 3 M de ciclos por fotograma 1080p) y, sobre todo, escribir y copiar
  8 MB por fotograma a la ventana por GDI. En el proceso de medios, unos 14 puntos son el decodificador de Windows al ritmo
  del vídeo (FFmpeg en Chrome gasta unos 10 para todo su renderer) y el resto demultiplexar, el audio y copiar cada fotograma
  a la memoria compartida.

Con el proceso de GPU (activado por defecto), el H.264 se decodifica por DXVA en él y se compone debajo de la ventana
sin pasar por la CPU: 14 % de un núcleo de mediana frente a 48 % por software y 16 % de Chrome con aceleración, en la
misma sesión (`docs/GPU.md`, 2.7 y 4.4). Con el vídeo dentro de un giro, un sesgo o una capa, o en incógnito, sigue por
software. Lo que sigue describe el camino por software y la propuesta original.

Decodificar y componer por GPU (diseño, prototipo y medidas en `docs/GPU.md`: Direct3D solo funciona con
win32k y `registryRead`, y con eso el resto del sandbox se conserva). Lo que haría falta:
- Decodificar: un `ID3D11Device` con soporte de vídeo (en el proceso de GPU, según la propuesta), entregado al decodificador de Media Foundation
  con un `IMFDXGIDeviceManager` (`MFT_MESSAGE_SET_D3D_MANAGER`). Los fotogramas salen como texturas NV12 en la GPU; se
  comparten con el navegador por un handle NT (`IDXGIResource1::CreateSharedHandle`) que el navegador duplica, como hoy la
  memoria compartida. Si el dispositivo no se crea o el controlador está en una lista de bloqueo, se sigue por software.
- Componer: la ventana dejaría GDI por DirectComposition: la página en una cadena de intercambio con alfa premultiplicado y
  cada vídeo en un visual por debajo, con una cadena de intercambio NV12 que DWM convierte y escala (o un plano de
  superposición del hardware). Según la propuesta, dibuja el proceso de GPU y el navegador solo muestra su superficie, sin
  cargar el controlador; el renderer no cambia.
- Sandbox, medido con hijos reales en una NVIDIA RTX 2060 (`docs/GPU.md`): sin win32k no se crea ningún dispositivo, ni
  WARP, y sin `registryRead` no se encuentra el controlador; con ambas cosas funcionan dispositivo, sombreadores, DXVA y
  superficies compartidas conservando LPAC, token restringido, «solo binarios de Microsoft» y «sin código dinámico». La
  propuesta es decodificar en un proceso de GPU con ese perfil, apagable por el usuario. AMD e Intel están sin medir. El
  hardware y el controlador pasan a procesar datos hostiles: Chrome lo asume con listas de controladores defectuosos.

Media Source Extensions (`MediaSource`, `SourceBuffer`, `SourceBufferList`, `URL.createObjectURL(mediaSource)`): el renderer
demultiplexa lo que se añade con un analizador propio de MP4 fragmentado (`rsm-media::fmp4`; el de Windows exige el archivo
entero), decide qué muestras quedan (marcas de tiempo, `timestampOffset`, ventana de añadido, sustitución de lo que había en el
tramo, `remove`, expulsión por cuota de 150 MB con vídeo y 12 MB solo audio, `QuotaExceededError`) y calcula `buffered`; al
proceso de medios solo le pasa las muestras, que este guarda y entrega a los mismos decodificadores de Windows creados a partir
de `avcC` y AudioSpecificConfig; HEVC (`hvcC`) va siempre al proceso de GPU, con sus VPS/SPS/PPS. `MediaSource.isTypeSupported`
responde según eso: `true` para MP4 con H.264 y AAC si el sistema los decodifica, y con HEVC (`hvc1`/`hev1`) solo si lo
decodifica el proceso de GPU (lo mismo que `canPlayType`); `false` para WebM, VP9, AV1, Opus o E-AC-3 (así YouTube elige H.264 y AAC), y `false` sin `codecs`
(`video/mp4` a secas, como Chrome). `navigator.mediaCapabilities` (`decodingInfo`, `encodingInfo`; también en los workers,
con los formatos que tenía la página al crear el primero; **pendiente**: un worker ya creado no se entera si después cambian
los formatos, p. ej. al arrancar o caerse el proceso de GPU o al activar WebM, y sigue respondiendo con los
que se le dieron) responde lo mismo que
`canPlayType` («probably») para `file` y que `isTypeSupported` para `media-source`, con la validación y los mensajes de
Chrome; `powerEfficient` solo para H.264 y HEVC hasta 4K; `webrtc` no se admite (no hay WebRTC). HEVC por MSE: el analizador y
la entrega al proceso de GPU tienen pruebas propias; la prueba extremo a extremo (fragmento generado con el codificador HEVC de
hardware) se omite en equipos sin ese codificador. Probado con dos pruebas
extremo a extremo (vídeo y audio juntos y en dos `SourceBuffer`, a trozos que parten las cajas, salto, `remove`, volver a
añadir, `endOfStream`, la imagen en pantalla y el audio en el sumidero) y en www.youtube.com: tras rechazar las cookies, «Big
Buck Bunny 60fps 4K» se reproduce con imagen y sonido (al sumidero nulo) y avanza al ritmo del reloj; en la consola solo hay
avisos propios de YouTube (`Polymer::Attributes: couldn't decode Array as JSON`). Limitaciones:
- Solo MP4 fragmentado con H.264 (`avc1`/`avc3`), HEVC (`hvc1`/`hev1`, solo con el proceso de GPU) y AAC. Nada de WebM en MSE, ni contenido cifrado (EME), ni `ManagedMediaSource`
  ni `MediaSource` en workers (`canConstructInDedicatedWorker` es `false`).
- Si el audio añadido va por delante del vídeo, el reloj se para al acabarse la imagen (`waiting`), como en Chrome, y
  sigue cuando llega el resto.
- Los eventos de cada `appendBuffer` y `remove` salen en una sola tarea. El audio que cruza la ventana de añadido se descarta
  entero, sin recortar. El modo `sequence` solo encadena grupos. `audioTracks`/`videoTracks` (del
  `SourceBuffer` y del elemento, con idioma del `mdhd`) deciden `activeSourceBuffers`, pero desactivar una pista no la
  deja de reproducir. Con archivos (sin MSE) las listas existen y estan vacias. Se aplica la lista de edicion (`elst`).
  MSE con `audio/mpeg` y `audio/aac` (ADTS), que generan sus tiempos, no se admite.
- La expulsión por cuota solo quita lo que queda más de 10 s por detrás del instante actual. `setLiveSeekableRange` no cambia
  `seekable`.
- Un segmento de inicialización nuevo (cambio de calidad o de codec) no afecta a lo ya añadido: cada muestra guarda su
  configuración y el decodificador se vacía y se recrea (en la GPU si estaba allí) justo antes de la primera muestra de la
  nueva, también tras un salto. Hay como mucho 32 configuraciones vivas por pista. `changeType` solo admite MP4. Añadir un
  `SourceBuffer` después de que todos tengan pistas no se admite (`QuotaExceededError`).
- Una URL `blob:` de un `Blob` (no de un `MediaSource`) como fuente de un medio no se reproduce.

Qué cubre WPT y qué cubren las pruebas de proceso real:
- WPT (`media-source` y `html/semantics/embedded-content/media-elements`) corre en el arnés del motor
  (`crates/engine/tests/wpt.rs`), sin procesos. Su anfitrión de pruebas trae un reproductor
  (`crates/engine/tests/common/player.rs`) que no inventa nada del medio: duración, dimensiones y pistas salen de los
  demultiplexores de `rsm-media` (`fmp4` para MP4, `webm` para WebM, `mp3` para MP3) sobre los bytes reales, y con Media Source
  Extensions, de las muestras y lo quitado que la página manda al reproductor. Lo simulado es solo decodificar (todo
  está decodificado al instante) y el reloj, que avanza con el reloj simulado de la prueba. Mide el modelo de la página
  (estados, eventos, `buffered`, `seekable`, duración, MSE), no la reproducción. El MP3 lo lee `rsm-media::mp3`
  (formato y duración: ID3v2, Xing/Info, VBRI o contando tramas, con límites); sin demultiplexor propio de Ogg, esos
  archivos dan «fuente no admitida» allí.
- La reproducción de verdad (proceso de medios, decodificadores de Windows y DXVA, reloj del navegador, composición)
  la prueban `crates/browser/tests/media.rs`, `gpu.rs` y `hevc.rs`, con sus procesos: son la referencia del reproductor.

Pruebas con archivos truncados y mutados con semilla fija, y matando el decodificador a mitad: el elemento recibe `error` y la
pestaña sigue. El vídeo de la portada de www.apple.com/es/ se reproduce en la propia página, y un vídeo VP9 de Wikimedia
Commons se reproduce y admite saltos con el ajuste de WebM activado.

No soportado o pendiente:
- DRM (EME): queda fuera.
- Decodificación por hardware: exige abrir el dispositivo gráfico dentro del sandbox (ver arriba).
- `textTracks`, `addTextTrack` y `HTMLTrackElement.track` existen con su tipo, etiqueta, idioma, modo y eventos (`change`,
  `addtrack`), pero no se descarga ni se pinta ningún subtítulo: `cues` y `activeCues` están siempre vacías y no hay `VTTCue`
  ni `addCue`.
- `requestFullscreen`, `requestVideoFrameCallback`, subtítulos, `captureStream`, imagen en imagen y `setSinkId`.
- Abrir un archivo de vídeo o audio directamente en la pestaña: se trata como una descarga.
- `playbackRate` cambia también el tono (`preservesPitch` no existe). Los giros de vídeo (`rotate` del MP4) se ignoran.
- `buffered` es proporcional a los bytes, no al índice del archivo. La CSP `media-src` no se aplica.
- La imagen la compone el navegador por debajo de la página, en un hueco transparente: no pasa por el renderer y sigue aunque un
  script lo ocupe (hay una prueba). Dentro de una traslación o una escala sigue componiéndose así (el vídeo de la portada de
  apple.com usa `translate(-50%)`); una máscara sin transparencia (`mask-image: radial-gradient(white, black)`, el truco de
  Safari) es solo un recorte y `isolation: isolate` sin mezclas dentro no abre capa. Dentro de un giro o de una capa
  (opacidad, filtros, mezclas) aún se dibuja como una imagen desde el hilo de la página: si empezó en la GPU, pasa a software
  al segundo y, con pocos fotogramas clave, no muestra nada hasta el siguiente (en un vídeo de un solo fotograma clave salta
  al final).
- `preload="none"`: la espera empieza al acabar el script que puso la fuente (el «estado estable» de la selección de
  recurso), así que `src` y `load()` seguidos no lanzan `abort`. El hueco solo se abre cuando ya hay un fotograma: hasta entonces un vídeo sin
  `poster` no tapa lo que tiene debajo.
- Un archivo puede atascar para siempre el analizador de Windows: a los 10 s sin avanzar (sin contar la red) el elemento recibe
  `error`, y ese hilo queda ocupado hasta que el proceso de medios termina.
- Hasta que termina la comprobación de formatos (unas décimas al arrancar), `canPlayType` supone H.264, AAC, MP3 y WAV.
- El proceso de medios de cada renderer nace con su primer vídeo o audio, a la vez que la descarga de los primeros bytes (o al
  adjuntar un `MediaSource`): crearlo cuesta de 20 ms a 2 s con el equipo cargado y así no se suma. Medido en las pruebas: de
  los primeros bytes a los metadatos, 50-120 ms. Se adivina el perfil (el de WebM solo si la página dice `webm`); si no se usa, se
  cierra a los 10 s como cualquiera sin reproductores.
- La latencia de salida (unos 120 ms en cola) no se descuenta más allá de lo que informa WASAPI, y la sincronía no se ha medido
  con un dispositivo real: las pruebas usan un sumidero nulo.
