# Medios

**Resumen:** Estado de `<audio>` y `<video>`, detección de formatos, MP4 fragmentado para MSE, conversión de color, composición bajo la página y memoria compartida de los reproductores.

`<audio>`, `<video>` y `Audio()` con descarga progresiva, búsqueda, controles nativos (ratón, teclado y pantalla completa),
indicador de sonido y silencio por pestaña. Los códecs son los de Windows; `canPlayType` responde según lo que un proceso de
medios consigue crear de verdad al arrancar. En un Windows 11 con las extensiones VP9, AV1 y Web Media instaladas:

| | Se reproduce |
|---|---|
| MP4 | H.264, AAC, MP3; VP9 (8 bits; 10 solo con GPU), Opus y FLAC con los decodificadores propios |
| WebM | VP8, VP9, Opus: solo si el usuario activa «Permitir vídeo WebM/VP9 con un aislamiento menor» (apagado por defecto) |
| Sueltos | MP3, AAC (ADTS), WAV, FLAC |
| Solo con GPU | HEVC (`hvc1`/`hev1`, Main; Main 10 sin probar con un vídeo real) en MP4: decodificado por DXVA en el proceso de GPU con un analizador propio (`rsm-media::hevc`); nunca por software. `canPlayType` y `MediaSource.isTypeSupported` lo anuncian solo si el proceso de GPU lo decodifica. En incógnito, igual, con su propio proceso de GPU |
| No | AV1, Ogg, HLS, DASH; Vorbis solo por Media Source Extensions (y Web Audio) |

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

Ritmo de los fotogramas: con un vídeo a la vista, el hilo que lleva el reloj (navegador) y la espera del reproductor son
de alta resolución. Medido con un vídeo de 30 fotogramas por segundo, el intervalo entre fotogramas publicados se desvía
de media 2 ms del ideal (antes 10 ms; uno de cada dos se iba más de 8 ms).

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
decodifica el proceso de GPU (lo mismo que `canPlayType`); WebM con VP9 según el hardware y con Opus y Vorbis siempre (ver
«VP9 en Media Source Extensions»); en MP4, además, VP9 (con la misma regla), Opus y FLAC; `audio/mpeg` siempre y `audio/aac`
(ADTS) si el sistema lo decodifica; `false` para AV1 o E-AC-3, y `false` sin `codecs`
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
- MP4 fragmentado (H.264, HEVC solo con GPU, VP9, AAC, Opus, FLAC), WebM (VP9, Opus, Vorbis) y MP3 o AAC (ADTS) sueltos.
  Nada de contenido cifrado (EME), `ManagedMediaSource`, VP8, AV1 ni MPEG-2 TS.
- `MediaSource` en un worker dedicado, con `MediaSourceHandle` y `video.srcObject`, como Chrome: el `MediaSource` y sus
  `SourceBuffer` viven enteros en el worker; la ventana entrega al reproductor las mismas órdenes y guarda duración y tramos.
  El handle se transfiere (también de vuelta, mientras no se haya puesto en `srcObject`) y se adjunta una vez (reutilizarlo,
  o `load()` con él puesto, da error 4); al soltarlo, el worker deja de sujetar su `MediaSource`. Lo que va del worker a la
  ventana cuenta en la misma cola que sus mensajes. Si el worker termina, el elemento queda sin datos y sin error; como en
  Chrome, si sonaba y la duración se conoce pasa al final (`timeupdate`, `pause`, `ended`), y si no, se queda donde está
  sin eventos. Con imagen se sigue viendo la última; el reproductor se queda sin muestras hasta la siguiente carga.
  Diferencia: la expulsión por cuota usa el instante del último `timeupdate` o `seeking`.
- Las órdenes al reproductor de un documento (o worker) van a lo sumo a 800 de golpe y 400 por segundo (64 MiB/s): al
  pasarse, el `appendBuffer` o `remove` siguiente espera con `updating` en `true`. La página sigue con sus temporizadores y
  fotogramas y el navegador no la cierra por inundarlo. Chrome no frena: admite varios miles por segundo.
- Si el audio añadido va por delante del vídeo, el reloj se para al acabarse la imagen (`waiting`), como en Chrome, y
  sigue cuando llega el resto.
- Los eventos de cada `appendBuffer` y `remove` salen en una sola tarea. El audio que cruza la ventana de añadido se descarta
  entero, sin recortar. El modo `sequence` solo encadena grupos. Un `SourceBuffer` entra en
  `activeSourceBuffers` con su segmento de inicialización; como en Chrome, no hay `audioTracks`/`videoTracks` (ni en el
  `SourceBuffer` ni en el elemento), así que no se puede elegir entre las pistas de un archivo. Se aplica la lista de
  edición (`elst`).
  `audio/mpeg` y `audio/aac` (ADTS) generan sus tiempos: modo `sequence`, y ponerles `segments` da `TypeError`.
- La expulsión por cuota solo quita lo que queda más de 10 s por detrás del instante actual. `setLiveSeekableRange` no cambia
  `seekable`.
- Un segmento de inicialización nuevo (cambio de calidad o de codec) no afecta a lo ya añadido: cada muestra guarda su
  configuración y el decodificador se vacía y se recrea (en la GPU si estaba allí) justo antes de la primera muestra de la
  nueva, también tras un salto. Hay como mucho 32 configuraciones vivas por pista. `changeType` solo admite MP4. Añadir un
  `SourceBuffer` después de que todos tengan pistas no se admite (`QuotaExceededError`).
- Con un cambio de tamaño (otra calidad, con otro segmento de inicialización o con los SPS/PPS dentro del flujo),
  `videoWidth`/`videoHeight` cambian y sale `resize` al mostrarse el primer fotograma del tamaño nuevo (también al
  volver atrás a la calidad anterior), como en Chrome. Lo añadido solo sustituye lo que hay desde el fin de lo anterior
  (algoritmo de fotogramas codificados de MSE): un fragmento que empieza con fotogramas B no quita los que necesitan.
- Píxeles que no son cuadrados (vídeo anamórfico), como en Chrome: la proporción la dice el contenedor (`pasp`, el tamaño
  de presentación del `tkhd` o `DisplayWidth`/`DisplayHeight` de WebM), no el flujo (la VUI del SPS no cuenta).
  `videoWidth`, el tamaño del elemento, `drawImage`, `createPattern` y `createImageBitmap` usan el tamaño natural;
  `texImage2D` y `requestVideoFrameCallback` (`width`/`height`), los píxeles del fotograma. En un archivo entero (no MSE)
  solo cuenta el `pasp`, que es lo que lee el sistema.
- Una URL `blob:` de un `Blob` (no de un `MediaSource`) como fuente de un medio no se reproduce.

Reproducción sin gesto, saltos y estadísticas, comparados con Chrome sin ventana en las mismas páginas de loopback:
- Sin gesto del usuario solo empieza lo silenciado: `muted` o volumen 0. Un vídeo sin pista de audio pero sin `muted`
  tampoco (`play()` da `NotAllowedError` y `autoplay` no arranca), y subir el volumen de lo que empezó solo lo pausa. Chrome
  con un perfil nuevo tampoco arranca solo un vídeo de YouTube con sonido; no hay índice de interacción con los medios (MEI)
  ni lista precargada.
- Al asignar `currentTime`, `readyState` baja a 1 en la misma asignación y sale `seeking` (y `waiting` si reproducía). Lo que
  cuente el reproductor mientras salta no cambia `readyState`. Al acabar, en este orden: `seeked` con `readyState` 4, y
  después `loadeddata` (si no había datos aún), `canplay`, `playing` (si reproducía) y `canplaythrough`. Se comprobó con MSE y con
  archivos, dentro y fuera de lo añadido, reproduciendo y en pausa, al volver a reproducir tras el final y al dar la vuelta con
  `loop`. El primer salto de un vídeo con `preload=metadata` (la miniatura de WhatsApp) tiene imagen en `seeked`. La única
  diferencia es que, con `preload=metadata` y un servidor local rápido, Chrome ya tiene datos antes de saltar (`loadeddata`
  antes de `seeking`) y RSmium no.
- `getVideoPlaybackQuality()` devuelve un `VideoPlaybackQuality` nuevo en cada llamada; también existen `webkitDecodedFrameCount`
  y `webkitDroppedFrameCount`. `totalVideoFrames` cuenta los fotogramas que da el decodificador, incluidos los anteriores al
  punto de un salto. `droppedVideoFrames` cuenta los que tocaba mostrar y se saltaron por llegar tarde; si no se ve, no se
  cuenta. Los contadores empiezan de cero con cada carga. `corruptedVideoFrames` es siempre 0: un fotograma con datos dañados
  para la reproducción con `MEDIA_ERR_DECODE` en vez de mostrarse. Chrome actualiza sus contadores a ratos; los de RSmium van al
  día. No existen `webkitAudioDecodedByteCount` ni `webkitVideoDecodedByteCount`.

VP9 por DXVA:
- `rsm-media::vp9` lee la cabecera sin comprimir (perfiles 0 y 2; 8 y 10 bits; 4:2:0), parte las supertramas (anexo B),
  lleva las ocho ranuras de referencia y sus tamaños, y llena `DXVA_PicParams_VP9` (208 bytes) y un corte corto por
  fotograma. El fotograma va entero al búfer de datos: la cabecera comprimida y los contextos de probabilidad los
  analiza y guarda el propio hardware, así que el lado de la CPU no decodifica entropía.
- Con el controlador real (RTX 2060), contra los 296 vectores oficiales de libvpx con su MD5 por fotograma
  (`crates/browser/tests/vp9.rs`, con `RSM_VP9_VECTORES`): 227 exactos al bit, inter incluidos. Los que fallan:
  64 de `vp90-2-02-size-*` (8 a 66 px), para los que el controlador no ofrece configuración y `rsm-sys` responde
  `Unsupported` (lo que deberá ir a la CPU); `vp90-2-13-largescaling` (19200 px, más que el límite de 16384); y cuatro
  `vp90-2-21-resize_inter_*` que bajan a la mitad (160x90) con el decodificador ya creado: el controlador rechaza esos
  fotogramas (`E_INVALIDARG`). El cambio de tamaño en fotogramas inter con referencias escaladas funciona por encima
  de ese mínimo.
- Empieza en un fotograma clave o en uno solo intra; lo que depende de referencias que faltan se salta, y tras un error
  espera al siguiente fotograma clave.
- Lo que no llega al controlador: referencias con una escala fuera de 1/16 a 2 (las tres activas), perfil 1 o 3 con
  4:2:0, un fotograma inter de otro perfil que el decodificador creado, y más de 8192·4352 píxeles
  (`rsm_media::MAX_VIDEO_PIXELS`, nivel 6.2) o 8192 de lado (`rsm_media::MAX_VIDEO_SIDE`, el mismo para todo el vídeo).
  El proceso de GPU reparte 2 GiB de memoria de vídeo entre todos los flujos, y como mucho 1,5 GiB a los de un mismo
  renderer (el navegador le dice de cuál es cada uno): cuentan las superficies de los decodificadores propios, las de
  Media Foundation (H.264, estimadas en 20 con el tamaño de la pista) y las texturas de los fotogramas copiados; si falta
  sitio para otro fotograma suelta los libres y los más antiguos que no se ven, sin bajar de dos. Deja crear 8
  decodificadores seguidos y uno más cada 16 paquetes. El navegador deja 8 vídeos por renderer en la GPU (además del
  máximo de 32 en total), y reserva el hueco bajo el mismo cerrojo con el que cuenta. La parte es por renderer, no por
  sitio de la pestaña: una página con iframes de dos dominios suyos (dos renderers) tiene dos partes, dentro siempre de
  los 2 GiB del total. La página de pruebas `gpu` da también los fotogramas decodificados por cada proceso de GPU (pid).
- VP9 no reordena: el proceso de medios tiene en camino como mucho lo que el reproductor tiene por delante (4) más dos,
  sumando los que ya tiene sin mostrar; H.264 y HEVC siguen con 24, lo que un búfer de imágenes entero necesita. Los
  paquetes que no devuelven imagen (un fotograma oculto suelto, lo anterior al primer fotograma clave) no cuentan; más
  de 24 ocultos sueltos seguidos se toman como un fallo del flujo (se sigue por software, o con error por encima de
  1080p). En la página local de 4K a 30 fps la memoria privada del proceso de GPU baja de unos 580 MB a unos 390 MB, sin más fotogramas perdidos.

VP9 en Media Source Extensions:
- El proceso de GPU dice al arrancar hasta qué tamaño decodifica VP9 de 8 y de 10 bits (prueba 8192x8192, 8192x4352,
  4096x2304, 3840x2160 y 1920x1088). El navegador lo pasa a los renderers del perfil normal como nombres de formato
  (`mse-vp9:WxH`, `mse-vp9-10:WxH`). Incógnito decodifica sus vídeos en su propio proceso de GPU (no mezcla píxeles con
  el normal) y sus renderers reciben lo que anuncia ese proceso, que ve el mismo adaptador: una página no distingue el
  perfil preguntando por VP9 o HEVC, y lo que se anuncia se reproduce. Ese proceso se arranca con el primer renderer de
  incógnito, no antes.
- `MediaSource.isTypeSupported` y `addSourceBuffer` admiten `video/webm` con `vp9` o `vp09.PP.LL.DD` (perfil 0 con 8 bits
  o perfil 2 con 10 bits, croma 4:2:0, niveles válidos) solo si el hardware lo decodifica. Como Chrome, `width` y
  `height` no cuentan: delatarían el tamaño máximo del hardware. `canPlayType` de archivos WebM no cambia (sigue siendo
  del perfil de extensiones).
- Como Chrome (`RenderMediaClient`), la respuesta espera a que el navegador sepa qué decodifica el proceso de GPU: los
  nombres de formato llevan la marca `gpu-decidida` cuando la GPU ya arrancó, falló o no hay. Sin ella, `isTypeSupported`
  de WebM y `canPlayType` de HEVC bloquean el hilo de la página hasta que llega (máximo 20 s; si se agota, no se vuelve a
  esperar y se responde con lo que haya). Mientras espera, el hilo del motor no contesta los `Ping` del navegador, que
  lo daría por colgado a los 8 s (YouTube pregunta al cargar): los contesta el hilo que lee el canal, solo durante esa
  espera. Medido en reposo: la GPU se decide de 0,5 a 1,4 s después de abrir el navegador
  (con carga, más de 8 s); una página que pregunta nada más cargar espera de 0,9 a 1,3 s. Chrome espera sin límite.
- El renderer lee el WebM con `rsm-media::webm::stream` (mismo `SourceBuffer` que MP4: marcas de tiempo, cuota, `buffered`).
  Pistas VP9 y Opus; otro codec hace fallar el segmento. Lo que el proceso de medios guarda antes de conocer las
  pistas se cuenta también en bytes (160 MB). Duración de cada muestra como Chrome: la de Opus, la que dice el TOC del
  paquete (RFC 6716; Chrome hace lo mismo); si no, hasta la siguiente de su pista; la última de un cluster, la mayor vista
  (o 63 ms en vídeo y 23 ms en audio), y espera al cierre del cluster.
- Opus (`audio/webm; codecs="opus"`, también dentro de `video/webm`) se decodifica en el proceso de medios con el
  decodificador propio (`rsm-codecs::opus`, `media/opus.rs`), a 48 kHz, con la ganancia y el mapa de canales de su
  `OpusHead`. Como Chrome (`OpusAudioDecoder`, `AudioDiscardHelper`): al empezar y tras cada salto descarta el
  `pre_skip` del codificador, aunque ocupe varios paquetes, y lo que sale va seguido desde el tiempo del primer paquete
  (lo descartado no cuenta; YouTube pone sus paquetes de 20 ms a 0, 21, 41... ms); el `DiscardPadding` de un
  `BlockGroup` recorta el final de su paquete (redondeado a la muestra más cercana; uno negativo se ignora). Tras un
  salto, el proceso de medios entrega el Opus desde 80 ms antes (el `SeekPreRoll` de WebM, como
  `SourceBufferStream::Seek` de Chrome: no antes del principio de lo guardado ni de un cambio de configuración; los
  huecos pequeños se cruzan, y uno mayor que medio segundo no cabe en 80 ms) y el reproductor descarta lo anterior al punto pedido. No responde a la GPU: `isTypeSupported` de solo
  Opus no espera al proceso de GPU. El analizador de paquetes no sale nunca del paquete: el tamaño de la última trama de
  un flujo autodelimitado (multiflujo) descuenta los bytes de su propio tamaño, como libopus, y cada trama se comprueba
  contra el final.
  Prueba extremo a extremo sin GPU: `media_source_opus` (`crates/browser/tests/media.rs`), con un WebM fabricado de
  paquetes CELT cualesquiera (no hay codificador) que suenan en el sumidero nulo.
- El proceso de medios pide el decodificador de la GPU (`VIDEO_CODEC_VP9`) con el tamaño de la pista. Si el controlador no
  lo acepta (tamaños por debajo de su mínimo, o un cambio de tamaño que rechaza) sigue con el VP9 propio por software
  (`rsm-codecs::vp9`, perfil 0, hasta 1920x1088; `media/soft.rs`). Ese límite se comprueba en la cabecera de cada
  fotograma, también los ocultos y solo intra, antes de reservar nada (`Decoder::set_max_size`). Por encima de 1080p no hay software: espera al proceso de
  GPU como HEVC, no se rinde por lentitud, y si la GPU falla el error llega a la página.
- Medido en loopback con un VP9 3840x2160 a 30 fps (24 s, solo vídeo) en una RTX 2060: primer fotograma a 200-240 ms del
  `sourceopen`, 0 perdidos en 714 fotogramas. Un vector de 66x66 pasa a software y llega al final. Prueba extremo a extremo:
  `vp9_mse_plays_on_gpu_and_falls_back_to_software` (`crates/browser/tests/gpu.rs`, con `RSM_VP9_VECTORES`).
- El VP9 de archivos WebM sigue por Media Foundation (perfil de extensiones), no por `rsm-codecs`.
- Si el controlador ofrece configuraciones pero alguna no se puede leer (`GetVideoDecoderConfig` falla; se vio una vez
  con VP9 4K en la RTX 2060), `rsm-sys` las vuelve a leer hasta tres veces antes de responder `Unsupported`. Sin
  configuraciones (tamaños por debajo del mínimo) no se reintenta: crear el decodificador con superficies mayores
  (64, 128 o 256 px) sí da configuración, pero el controlador rechaza después esos fotogramas (`E_INVALIDARG` en los 64
  vectores `vp90-2-02-size-*`), así que siguen yendo a software.
- YouTube (una carga, 2026-12-22, perfil nuevo, pestaña silenciada): pide VP9 2160p con Opus, como Chrome
  (`vp9 (313) / opus (251)` en sus estadísticas), y reproduce (6 s, 3 perdidos de 167) hasta que el diálogo de
  cookies, que sale tarde, la pausa. Otra carga, rechazando las cookies: 2160p, 19,5 s, 6 perdidos de 492.
- Sonido de YouTube comprobado sin oírlo (2026-12-22): con una instrumentación temporal (no está en el código) se
  guardaron los 30 s de Opus que la página añadió (1500 paquetes de 20 ms, estéreo, `pre_skip` 312), se pasaron por el
  `Store` real y se decodificaron con el Opus propio y con el de Windows (`MSOpusDecoder.dll`) como referencia: mismas
  muestras (1 439 688) sin desfase, 78,4 dB de señal/ruido en total y 59,8 dB en el peor segundo (el primero), con una
  diferencia máxima de 0,003. Tras un salto a 15 s, desde 80 ms antes: 28,6 dB en los primeros 20 ms y 48,5 dB en el
  primer segundo; sin ese margen, 8,0 y 27,4 dB.

WebM por trozos para Media Source Extensions (`rsm-media::webm::stream`): segmento de
inicialización (EBML, `Segment`, `Info`, `Tracks`) y clusteres de tamaño conocido o desconocido, en trozos de cualquier
tamaño; los fotogramas salen según se completa cada bloque. Solo guarda un elemento que lee (cabeceras hasta 4 MiB,
bloques hasta 16 MiB, y un tamaño mayor falla al llegar su cabecera); `Cues`, `SeekHead`, `Void`, capítulos y etiquetas se
saltan sin guardarlos. Como en Chrome, un elemento desconocido a nivel de segmento es un error, y también un codec que no
es VP8, VP9, AV1, Opus o Vorbis, o una pista cifrada.

YouTube sin sesión (perfil nuevo, sin Google Search):
- Con H.264 y AAC, YouTube ofrece como mucho 1080p; Chrome llega a 2160p con VP9 o AV1.
- CPU y memoria de todo el árbol de procesos con 1080p a 60 fps: RSmium, 80-90 % de un núcleo y 510-600 MB privados;
  Chrome sin ventana y silenciado, 75-78 % y unos 850 MB. No son situaciones iguales.
- Los saltos en vídeos que YouTube sirve por GET funcionan. Con SABR (POST a `videoplayback`), YouTube pide el destino
  después de `waiting`, como en Chrome. Su petición lleva ya la estimación de ancho de banda (campo 1.23 de
  `ClientAbrState`), que faltaba sin `navigator.connection`. En dQw4w9WgXcQ el salto llega a `seeked`. En aqz-KE-bpKQ el
  servidor responde siempre «atestación requerida» (parte UMP 58, `STREAM_PROTECTION_STATUS` 3) sin medios, aunque la
  petición lleva un token de atestación. Chrome recibe 2 (pendiente) y luego 1 (bien). Unas peticiones a `videoplayback`
  sin `rn` reciben 403. Que se acepte la atestación es cosa de la integridad de Google: no se intenta engañar.
- Cambiar la calidad a 1080p (`setPlaybackQualityRange`) deja el vídeo en pausa a los pocos segundos.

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

Pistas de texto, fotogramas, tono y sesión de medios:
- `<track>` y `addTextTrack` con `VTTCue`: el archivo WebVTT se descarga (mismo origen salvo que el vídeo lleve
  `crossorigin`; vale la CSP `media-src`), las entradas entran y salen según avanza el medio (`enter`, `exit`, `cuechange`,
  `pauseOnExit`, también las que se saltan entre dos comprobaciones), `getCueAsHTML` da el árbol como Chrome y lo activo en
  una pista `showing` de `subtitles` o `captions` se pinta sobre el vídeo (posición, tamaño, alineación, ajuste de línea y
  sin pisarse; cursiva, negrita y subrayado). `::cue` y `::cue(...)` (etiqueta, clases, identificador y `voice` o `lang`)
  les ponen color, fondo, letra, sombra, subrayado, visibilidad y opacidad; como en Chrome, las clases de color
  (`<c.yellow>`) no traen color propio. `::cue(:past)` y `::cue(:future)` siguen las marcas de tiempo del texto como los
  define WebVTT (y no cambian la letra): un trozo es pasado solo con una marca ya alcanzada detrás de él, mientras que
  Chrome da por pasado todo lo anterior a la primera marca por llegar, también en entradas sin marcas. Los controles de un
  vídeo con pistas de subtítulos tienen un botón `CC` con la lista (desactivados y cada pista); con el foco en el vídeo,
  `C` la abre, las flechas, `Inicio` y `Fin` señalan una fila, `Intro` o `Espacio` la eligen y `Escape` o `Tab` la
  cierran (los lectores de pantalla no la ven: el navegador aún no los atiende). Un `<track default>` que mete un script
  entra `disabled` y se elige en una tarea posterior, y la lista avisa con `addtrack`; al quitar un `<track>`, con
  `removetrack`. De las pistas del analizador se entera, como en Chrome, quien escucha mientras el documento se lee. No se
  hace: texto vertical (`vertical` se guarda pero se pinta en horizontal), regiones (`VTTRegion` no existe, como en
  Chrome) ni ruby encima de la base. En el texto de una entrada solo se resuelven `&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&nbsp;`, `&lrm;`,
  `&rlm;` y las referencias numéricas, no toda la tabla de HTML. Límites: 4 MiB y 4096 entradas por archivo, 8 KiB por
  entrada.
- El menú contextual de un `<video>` o un `<audio>` tiene, como Chrome, «Bucle», «Mostrar todos los controles», abrir y
  copiar su dirección (no la de un `blob:`) y, en un vídeo, «Imagen en imagen»: una sola ventana flotante para todo el
  navegador, que no toma el foco y se va con su página. No hay «Guardar vídeo como» ni copiar el fotograma.
- `requestVideoFrameCallback` corre con cada fotograma nuevo antes de `requestAnimationFrame`. `mediaTime` es la marca
  del propio fotograma (no se da `processingDuration`) y `presentedFrames` cuenta los que ha visto la página.
- `preservesPitch` (encendido por defecto): a otra velocidad el sonido se estira solapando trozos (WSOLA) en el mezclador
  del navegador. No hay `webkitPreservesPitch`, como en Chrome.
- `navigator.mediaSession` guarda `metadata` (`MediaMetadata` con `artwork` y capítulos), `playbackState`,
  `setPositionState` y las acciones, con las comprobaciones y los nombres que admite Chrome. Las teclas multimedia que
  llegan con la ventana enfocada llaman a la acción puesta o, sin ninguna, paran y reanudan lo que sonaba; mientras
  están los controles de Windows (abajo), que las entregan ellos, la página solo ve la tecla.
- Controles de medios de Windows (SMTC: volumen, pantalla de bloqueo, teclas con la ventana en segundo plano): los pone
  solo el proceso del navegador (`rsm-sys`, `window/media_panel.rs`), de la pestaña que sonó la última. Enseñan título,
  artista y álbum (acotados y sin caracteres de control; sin `metadata`, el título de la pestaña), si se reproduce, la
  barra de tiempo y «siguiente»/«anterior» si la página los atiende. Lo pulsado llega a la página como acción de
  `mediaSession` y, sin ella, actúa sobre el medio; como en Chrome, todo menos parar y pausar cuenta como gesto. Se
  quitan al cerrar o silenciar la pestaña (salvo con su vídeo en la ventana flotante), al navegar o si muere su
  proceso. Un sonido de 5 s o menos no los pide, ni WebAudio. En incógnito solo dicen que un sitio está reproduciendo.
  Diferencias con Chrome: no se manda carátula (`artwork`), no hay avance/retroceso de 10 s y no se ocultan al bloquear
  la pantalla. Las pruebas no tocan el panel real (anotan lo que iría).

No soportado o pendiente:
- DRM (EME): queda fuera.
- Decodificación por hardware: exige abrir el dispositivo gráfico dentro del sandbox (ver arriba).
- `captureStream` y `setSinkId`.
- `srcObject` admite `null`, un `MediaSourceHandle` o un `MediaStream` (que hoy solo existe en el modo de prueba); como en
  Chrome, un `MediaSource` da `TypeError`. Con un flujo no hay reproductor: el motor lleva el estado y el reloj, y lo hace
  sonar un contexto de Web Audio propio (cuenta entre los 64). Suena la primera pista de audio que tenía el flujo al
  cargarlo; `ended` llega cuando no queda ninguna viva.
- Abrir un archivo de vídeo o audio directamente en la pestaña: se trata como una descarga.
- Los giros de vídeo (`rotate` del MP4) se ignoran.
- Qué cargar se decide tras la tarea del script (estado estable): hasta entonces `networkState` es `NETWORK_NO_SOURCE` y
  `currentSrc` está vacío, y `loadstart` llega después.
- Un `<audio>` o `<video>` que ningún script recuerda no se recoge mientras tiene algo en marcha (suena o espera datos
  para sonar, salta, elige o carga su recurso, o está en la ventana flotante), como en Chrome; con solo un
  `MediaSource` abierto y sin reproducir, sí. Fuera de esto, en el documento en blanco de un marco no se sujeta nada.
- Contrapresión de `MediaSource`, **pendiente**: el renderer frena lo que va al reproductor a 3000 mensajes de golpe y
  1000 por segundo, por proceso (el navegador admite de un renderer 2000 por segundo y 4096 sin leer). Un `appendBuffer`
  cuesta unos 3 mensajes por pista, traiga los fragmentos que traiga. Medido con 4 vídeos, trozos de un fragmento de 100 ms
  y un salto cada 100 ms: se llegan a pedir 4000 en el primer segundo y el búfer se llena más despacio;
  añadiendo sin pausa datos ya descargados, sin ritmo, llegaban a 12.200 por segundo y el navegador cerraba la página. Lo
  otro es que el navegador dé crédito para estos mensajes; se hará si un reproductor real lo necesita.
- En `MediaSource`, un audio cuyos paquetes duran más de lo que dicen sus marcas de tiempo suena entero y el reloj se
  adelanta a la línea de tiempo: la prueba `waiting-for-audio` de WPT se queda colgada (Chrome tampoco la pasa: llena la
  cuota). No acaban `appendbuffer-quota-exceeded` (añadir hasta llenar la cuota de audio tarda más que el plazo de la
  prueba; sin medir por qué) ni `worker-duration`. Al recortar `duration` por debajo del instante actual, el salto llega
  con la respuesta del reproductor y no en el acto (`seeking` es `false` justo después; Chrome, `true`).
- `buffered` es proporcional a los bytes, no al índice del archivo.
- La imagen la compone el navegador por debajo de la página, en un hueco transparente: no pasa por el renderer y sigue aunque un
  script lo ocupe (hay una prueba). Dentro de una traslación o una escala sigue componiéndose así (el vídeo de la portada de
  apple.com usa `translate(-50%)`); una máscara sin transparencia (`mask-image: radial-gradient(white, black)`, el truco de
  Safari) es solo un recorte y `isolation: isolate` sin mezclas dentro no abre capa. Dentro de un giro o de una capa
  (opacidad, filtros, mezclas) aún se dibuja como una imagen desde el hilo de la página: si empezó en la GPU, pasa a software
  al segundo y, con pocos fotogramas clave, no muestra nada hasta el siguiente (en un vídeo de un solo fotograma clave salta
  al final).
- `preload="none"`: la espera empieza al acabar el script que puso la fuente (el «estado estable» de la selección de
  recurso), así que `src` y `load()` seguidos no lanzan `abort`. No vale para un `blob:` (el de un `MediaSource`
  incluido), que se carga igual, como en Chrome. El hueco solo se abre cuando ya hay un fotograma: hasta entonces un vídeo sin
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
