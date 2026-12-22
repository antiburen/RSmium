# Aceleración por GPU

Estado: **fase 2 en curso** (perfil aprobado: el de 2.5, activado por defecto). Hecho y probado de extremo a extremo:
proceso de GPU real (`rsmium::gpu`, lanzado por `host::gpu`) con latido, caída a software y lista de bloqueo; la ventana
se presenta por DirectComposition desde él sin que el navegador cargue el controlador; incógnito tiene su propio
proceso de GPU; ajuste en Configuración > Sistema y `--sin-gpu`. Hecho también: vídeo H.264 por DXVA en el proceso de GPU
(2.7); medidas en 4.4.

Pruebas de fallo (`crates/browser/tests/gpu.rs`, la aplicación entera con sus procesos reales): proceso de GPU
colgado, hostil (basura en el arranque), que se cae, que pierde el dispositivo, que contesta con superficies que no
se pidieron o con un handle que no es una superficie, que intenta escribir en los píxeles de la ventana, sin GPU y con
el controlador bloqueado. En todos los casos cada captura sale pintada, la interfaz no se bloquea más de un instante
(se mide el mayor hueco entre pasos del guion: como mucho 0,9 s en la prueba más dura, el máximo admitido es 1,5 s) y,
tras tres caídas, la GPU queda desactivada con la ventana por GDI. La interfaz nunca espera al proceso de GPU para crear
una superficie, y como mucho 300 ms a que suba un fotograma: si no llega, la ventana vuelve a GDI en el acto.

Todo proceso aislado arranca con el modo de error silencioso (`sandbox::QUIET_ERROR_MODE`): la captura de pantalla de
NVIDIA (`nvspcap64.dll`) se inyecta en los procesos con Direct3D y la política de firmas la bloquea; sin ese modo,
Windows mostraba un diálogo «Imagen incorrecta» (0xC0000428) en el escritorio y el proceso esperaba a que se cerrara.

Prototipo: `rsm-sys::gpu` (Direct3D 11, DXGI y DirectComposition con FFI propia), `Demuxer::video_decoder_gpu` (DXVA),
`sandbox::Relax` con tres relajaciones nuevas (`win32k`, `dynamic_code`, `non_microsoft_binaries`) y
`process::cpu_cycles`. Pruebas: `cargo test -p rsm-sys --test gpu` (las que necesitan una GPU real se omiten diciéndolo).
Medidas: `cargo run --release -p rsm-sys --example medir_gpu -- [video.mp4]`.

Equipo de las medidas: Windows 11, NVIDIA GeForce RTX 2060 (controlador 32.0.16.2147), Core i5-12600KF, monitor
1920×1080 a 60 Hz. Solo se ha probado un fabricante: AMD e Intel quedan por medir (sección 3.4).

## 1. Resumen

- **Direct3D necesita win32k.** Sin las llamadas al sistema de win32k no se crea ningún dispositivo, ni siquiera WARP
  (`E_UNEXPECTED`): Direct3D llega al núcleo gráfico (`dxgkrnl`) por llamadas `NtGdiDdDDI*`, que son de win32k. Es la
  única restricción del renderer que hay que quitar, más `registryRead` (sin ella el sistema no encuentra el
  controlador: `DXGI_ERROR_UNSUPPORTED`).
- **Lo demás se conserva**, también con el controlador de NVIDIA cargado y decodificando: AppContainer de privilegios
  reducidos (LPAC), token restringido, integridad baja, solo binarios firmados por Microsoft (el controlador de NVIDIA
  carga igual, probablemente porque su firma WHQL la emite Microsoft), sin código dinámico, sin procesos hijos, job sin portapapeles, sin red y
  sin archivos del usuario.
- `d3dcompiler_47.dll` compila HLSL incluso con el sandbox del renderer completo.
- El proceso aislado comparte con el navegador texturas (handle NT) y superficies de composición (handle de
  DirectComposition) que el navegador muestra **sin crear un dispositivo Direct3D**: el controlador no entra en el
  proceso privilegiado.
- Ganancia medida: decodificar H.264 1080p pasa de 11,7 a 0,7 ms de CPU por fotograma (de 35 % a 2 % de un núcleo a
  30 fps); presentar a pantalla completa, de 2,3-2,9 ms (GDI) a 0,5-0,65 ms si la imagen ya está en la GPU. El 37 % del
  vídeo de referencia quedaría, estimado, en 10-15 % (sección 4).
- Lo que **no** arregla: la lentitud al cargar páginas y los botones que tardan en responder son de estilo, layout,
  scripts y rasterizado por CPU, no de presentar. La GPU solo ayuda ahí cuando el rasterizado también vaya a la GPU, que
  es otro proyecto (sección 6).

## 2. Diseño del proceso de GPU

### 2.1 Procesos y canales

```
                      +------------------- navegador (sin dispositivo D3D) -------------------+
                      | ventana, interfaz, arbol DirectComposition (dcomp.dll), lanza procesos |
                      +--------^------------------------^-------------------------^-----------+
                   superficie  | handle DComp     orden, |damage, fotos          | paquetes H.264
                               |                         |                        | (via navegador)
renderer --memoria compartida--+--> proceso de GPU <-----+-------- proceso de medios (demultiplexa, audio)
 (pinta en CPU)  (solo lectura)      D3D11 + controlador, compone, decodifica DXVA
```

- **Uno por perfil del navegador**, como Chrome. Lo lanza el navegador, solo si el ajuste está activado (2.6) y solo
  cuando hay algo que componer. Es el único proceso con el controlador cargado.
- **Navegador ↔ GPU**: el navegador sigue siendo quien decide; el proceso de GPU solo ejecuta órdenes y devuelve
  superficies. Le pasa, duplicados de solo lectura, los mismos handles de memoria compartida que hoy usa para componer
  (página de cada marco, interfaz) y le dice qué zonas cambiaron. El proceso de GPU sube solo esas zonas, compone con
  sombreadores (copia escalada, alfa, NV12→RGB) y presenta en una superficie de composición cuyo handle el navegador
  pone en su árbol de DirectComposition (probado: `SurfaceProducer` / `SurfaceView`).
- **Medios ↔ GPU**: el vídeo con decodificación por hardware se decodifica *en el proceso de GPU*, como en Chrome. El
  proceso de medios sigue demultiplexando y decodificando audio; los paquetes H.264 pasan por el navegador (que ya hace
  de intermediario) en memoria compartida. Así los fotogramas no salen nunca de la GPU ni hace falta un segundo proceso
  con el controlador cargado. Un códec sin hardware sigue en el proceso de medios por software, como hoy.
- **Renderer ↔ GPU**: en la fase 2 no hablan. Con WebGL (sección 5) el renderer tendrá un canal propio con el proceso de
  GPU, que el navegador crea y entrega, como los de Chrome.

### 2.2 Órdenes que acepta (todas validadas como hostiles)

El proceso de GPU desconfía de quien le habla y quien le habla desconfía de él: si se compromete, solo puede mentir sobre
píxeles. Formato binario de `rsm-protocol`, con decodificación que valida todo.

| Orden | Validación en el proceso de GPU |
|---|---|
| `CreateSurface { id, width, height }` | id nuevo, tamaño ≤ 16 384 y ≤ presupuesto de memoria de GPU por proceso |
| `AttachSharedMemory { id, handle, width, height, stride }` | handle duplicado por el navegador; tamaño de la sección ≥ `stride × height` (lo comprueba el mapeo); solo lectura |
| `Damage { surface, rects[] }` | rectángulos recortados a la superficie; como mucho 64; si no, toda |
| `Compose { surface, layers[] }` | capas con id existente, rectángulos finitos y dentro de límites, opacidad 0..1, ≤ 256 capas |
| `VideoConfigure { player, codec, width, height, avcC }` | códec admitido por hardware; tamaño ≤ 8192 y ≤ 8K de píxeles; `avcC` ≤ 64 KiB |
| `VideoPacket { player, offset, len, pts, key }` | dentro de la sección compartida del reproductor; ≤ 16 MiB por reproductor (como hoy) |
| `Destroy { id }` / `Resize` / `LoseDevice` (prueba) | id existente del propio cliente |

| Respuesta del proceso de GPU | Validación en el navegador |
|---|---|
| `SurfaceReady { id, handle }` | id que pidió; el handle se duplica desde el hijo y solo se acepta si `CreateSurfaceFromHandle` lo admite |
| `SurfaceFailed { id }` | id que pidió; no se pudo crear (sin memoria, demasiadas): la ventana sigue por GDI. Toda `CreateSurface` tiene respuesta: las que la ventana deja de esperar se recuerdan hasta que llega, y con más de 64 sin respuesta el proceso se expulsa |
| `VideoFrame { player, pts, texture }` | reproductor existente; pts finito; textura abierta con `open_shared`, que exige BGRA o NV12, un nivel y tamaño admitido |
| `DeviceLost { reason }` / `Stats` | solo informativos |

Reglas comunes: identificadores que reparte quien crea (nunca punteros ni índices de tabla), límites en constantes,
ningún tamaño de reserva dictado por el mensaje, presupuesto de memoria de GPU por cliente (texturas contadas en bytes)
y ritmo acotado (las órdenes de un cliente se procesan en orden y con cola de tamaño fijo).

### 2.3 Texturas y superficies compartidas

- **Handles NT.** `create_shared_texture` crea la textura con `SHARED | SHARED_NTHANDLE` y su handle con la DACL por
  defecto del token (en el hijo aislado, la que fija el sandbox). Quien la recibe la duplica desde el otro proceso
  (`receive_shared_handle`, igual que hoy la memoria compartida pero en sentido inverso) y la abre con `open_shared`,
  que la rechaza si no es una textura 2D BGRA de un nivel y tamaño admitido. Un valor ajeno solo da al navegador un
  handle de algo que el hijo ya tenía y que `OpenSharedResource1` rechaza (probado con una sección de memoria).
- **Sincronización.** El prototipo usa `Flush` y lectura síncrona. En la fase 2: mutex con clave (`IDXGIKeyedMutex`)
  o vallas compartidas (`ID3D11Fence`, Windows 10) para no leer una textura a medio escribir.
- **Superficies de composición.** El proceso de GPU crea un handle de superficie (`DCompositionCreateSurfaceHandle`) y
  una cadena de intercambio sobre él (`IDXGIFactoryMedia`); el navegador lo duplica y lo pone como contenido de un visual
  con un dispositivo de DirectComposition *sin* dispositivo Direct3D. Probado de un hijo aislado al padre, comprobando
  el color en la captura de la ventana.
- **Vídeo.** Los fotogramas DXVA son texturas NV12 del proceso de GPU, que las compone él mismo. Más adelante, un visual
  propio con una cadena de intercambio de decodificación (`CreateDecodeSwapChainForCompositionSurfaceHandle`) permite
  que DWM use un plano de superposición del hardware.

### 2.4 Caída a software

- **No arranca, o el dispositivo no se crea** (sin GPU, controlador en la lista de bloqueo, adaptador de software):
  todo sigue como hoy (GDI y decodificación por software). WARP **no** se usa como alternativa: gasta más CPU que GDI.
- **Arranca despacio**: mientras el proceso siga vivo y gastando CPU no cuenta como caída (con el equipo saturado o el
  antivirus revisando el binario puede tardar minutos). Si en 15 s no avanza nada (ni mensajes ni tiempo de CPU), o
  gasta 60 s de CPU propia sin terminar, sí cuenta. El tope es de CPU y no de reloj: con otros procesos ocupando la CPU y
  la GPU, un arranque llegó a pasar de 3 minutos con unos 5 s de CPU. Si muere al nacer, sin llegar a saludar (el
  sistema no pudo cargarlo, 0xC0000142), se relanza hasta 3 veces sin contarlo. Mientras tanto, GDI.
- **Se cuelga**: el navegador le manda un latido cada segundo; sin respuesta en 10 s (como el vigilante de Chrome: con
  el equipo saturado un proceso sano puede tardar segundos en tener turno, y cada falsa caída acerca la GPU a quedar
  desactivada) lo mata y relanza. La interfaz no espera ese plazo: cada fotograma espera como mucho 300 ms a que se
  suba, y si no, la ventana vuelve a GDI en el acto con la imagen que tiene en memoria compartida (la página nunca deja
  de pintarse en CPU, así que no hay nada que recuperar). Los reproductores DXVA pasan a software desde el último fotograma clave.
- **Se cae o pierde el dispositivo** (`removed_reason`, reinicio del controlador): se relanza. Tres caídas en 5 min
  desactivan la GPU hasta reiniciar el navegador, como Chrome.
- **Lista de bloqueo** de controladores, propia y mínima (fabricante, dispositivo, versión), que se consulta antes de
  lanzar: empieza vacía y se llena con lo que fallen las pruebas y los usuarios.

### 2.5 Perfil de aislamiento propuesto

Medido con hijos reales (`gpu_sandbox_matrix`): cada fila parte del perfil de medios estricto y cambia una cosa. Cada hijo
crea un dispositivo de hardware y otro WARP, compila HLSL, dibuja y lee el resultado, comparte una textura y una
superficie con el padre, crea un dispositivo de DirectComposition y decodifica un H.264 con DXVA. En **todas** las filas se
comprobó además: sin red (tampoco loopback), sin leer ni listar archivos del usuario y sin crear procesos.

| Perfil | Disp. GPU | WARP | Compilar HLSL | Dibujar | DComp | DXVA | Textura al padre | Superficie al padre | Qué falla |
|---|---|---|---|---|---|---|---|---|---|
| Renderer (todo cerrado) | no | no | **sí** | no | no | no | - | - | `E_UNEXPECTED` al crear el dispositivo |
| Medios estricto (renderer + `registryRead`) | no | no | sí | no | no | no | - | - | igual |
| + binarios no Microsoft | no | no | sí | no | no | no | - | - | igual |
| + código dinámico | no | no | sí | no | no | no | - | - | igual |
| + AppContainer normal (sin LPAC) | no | no | sí | no | no | no | - | - | igual |
| + token sin restringir | no | no | sí | no | no | no | - | - | igual (y lee el registro del usuario) |
| Todo relajado salvo win32k | no | no | sí | no | no | no | - | - | igual |
| **Propuesto: medios estricto + win32k** | **sí** | **sí** | **sí** | **sí** | **sí** | **sí** | **sí** | **sí** | nada |
| Renderer + win32k (sin `registryRead`) | no | sí | sí | WARP | no | no | - | - | `DXGI_ERROR_UNSUPPORTED`: no encuentra el controlador |
| Todo relajado | sí | sí | sí | sí | sí | sí | sí | sí | nada (y lee el registro del usuario) |

Restricción por restricción, para el proceso de GPU:

| Restricción del renderer | ¿Compatible? | Qué falla sin relajarla |
|---|---|---|
| Sin win32k | **No** | Ningún dispositivo, ni WARP; tampoco DirectComposition ni DXVA |
| AppContainer sin capacidades | **No**: hace falta `registryRead` | El controlador no se localiza; solo WARP |
| LPAC (privilegios reducidos) | Sí | — |
| Token restringido | Sí | — |
| Solo binarios de Microsoft | Sí con NVIDIA (WHQL); AMD e Intel sin medir | — |
| Sin código dinámico | Sí con NVIDIA; AMD e Intel sin medir | — |
| Sin procesos hijos, job (1 proceso, memoria, sin UI ajena) | Sí; el portapapeles sigue bloqueado aunque cargue `user32` | — |

Perfil propuesto, `RSmium.Gpu`: **el de medios estricto con win32k**. Relaja respecto al renderer exactamente dos cosas:
`registryRead` (la misma que medios) y las llamadas a win32k. Conserva: LPAC, token restringido con integridad baja, solo
binarios de Microsoft, sin código dinámico, sin procesos hijos, job con un proceso, límite de memoria y restricciones de
interfaz (sin portapapeles, sin handles de ventanas ajenas), sin red, sin archivos del usuario, sin registro del usuario.

Lo que se pierde al permitir win32k, y por qué se acepta: es la superficie de ataque del núcleo más usada para escapar
de sandboxes; por eso el renderer la cierra y la seguirá cerrando. El proceso de GPU, en cambio, no ejecuta JavaScript ni
analiza HTML: solo recibe órdenes validadas, píxeles ya rasterizados y paquetes de vídeo. Además el controlador del
fabricante procesa en modo núcleo lo que se le manda, así que se hereda su superficie de ataque. Chrome asume lo mismo
(su proceso de GPU no bloquea win32k). Mitigación posible más adelante: el filtro de llamadas al sistema de win32k
(`ProcessSystemCallFilterPolicy`), que no está documentado; no se propone ahora.

Si en otro equipo el controlador no carga con «solo binarios de Microsoft» o «sin código dinámico», el dispositivo no se
crea y se cae a software (2.4); **nunca se relaja sola**. Si hiciera falta para AMD o Intel, sería una decisión aparte,
medida y por fabricante.

### 2.6 Ajuste de usuario

«Usar aceleración por hardware cuando esté disponible», en Configuración > Sistema, como Chrome. Al cambiarlo, se aplica
al reiniciar el navegador (Chrome hace lo mismo; evitar un cambio en caliente simplifica la caída a software). Sin GPU,
con la GPU en la lista de bloqueo o tras tres caídas, el ajuste se ve activado pero con una nota «no disponible».

**Valor por defecto recomendado: activado**, si el usuario acepta el perfil de 2.5.

| | Activado | Desactivado |
|---|---|---|
| CPU con vídeo 1080p | ~10-15 % de un núcleo (estimado) | 37 % (medido) |
| Batería, ruido y calor | mejor | peor |
| WebGL (cuando exista) | posible | no (como Chrome sin GPU: `getContext` nulo) |
| Procesos con win32k | +1 (el de GPU) | ninguno aislado |
| Código del fabricante | se carga en un proceso aislado | nunca |
| Fallos del controlador | cuelgues y reinicios del proceso de GPU, con caída a software | no aplican |

Lo que pesa a favor: el perfil propuesto conserva todo salvo win32k, el navegador no carga el controlador, el
renderer no cambia y el vídeo es el caso más común de consumo. En contra: un proceso más con acceso a win32k y al
controlador, y depender de la calidad de cada controlador.

### 2.7 Vídeo por DXVA (hecho)

```
proceso de medios (demultiplexa, audio, decide cuándo toca cada fotograma)
   --FromMedia::GpuOpen / GpuPacket (Annex B)--> navegador --ToGpu::VideoOpen / VideoPacket--> proceso de GPU
   <--ToMedia::GpuFrame { frame, time }--        navegador <--FromGpu::VideoFrame--           (decodifica y guarda)
   --FromMedia::GpuShow { frame }--> navegador: compone ese fotograma debajo de la ventana (ToGpu::Present, videos)
```

- El reproductor del proceso de medios (`media/player.rs`) no cambia de lógica: solo su decodificador, que puede ser
  local o remoto (`media/remote.rs`). El remoto manda las muestras y recibe números de fotograma; los píxeles se
  quedan en la GPU (copia GPU a GPU a una textura propia y conversión NV12 a RGB con un sombreador al componer).
- Solo se decodifica en la GPU mientras alguna ventana normal se presenta por ella (si no, nadie podría componer esos
  fotogramas). Al aparecer, los vídeos en curso pasan a la GPU en su siguiente fotograma clave (`ToMedia::GpuReady`);
  al desaparecer, o si el proceso de GPU falla, se cuelga o deja de entregar fotogramas 3 s, el reproductor sigue por
  software desde el siguiente fotograma clave (`ToMedia::GpuLost`) o, si no queda ninguno por delante (vídeos con un
  solo fotograma clave), desde el anterior al instante actual, decodificando sin mostrar hasta allí.
- Incógnito no decodifica en la GPU: tiene su propio proceso de GPU, que solo presenta.
- Con el vídeo dentro de una transformación o una capa (opacidad, filtros), en una pestaña de fondo o fuera de la
  vista, el renderer lo dibuja desde la memoria compartida de fotogramas o nadie lo ve: el navegador lo pasa a software
  (`MediaHub::reconcile`, con 2 s de margen entre cambios) y lo devuelve a la GPU cuando vuelve a componerlo él.

- **Lectura de fotogramas.** WebGL (`texImage2D(video)`) y los lectores en CPU (`drawImage`, `createImageBitmap`)
  piden el fotograma con `rsm_webgl::gl::remote::Request::VideoTexture`/`VideoPixels` por el canal de WebGL; el
  navegador comprueba que el reproductor es de la página y pasa `VideoTextureAt`/`VideoPixelsAt` (flujo y fotograma)
  al proceso de GPU, que dibuja el fotograma en la textura de WebGL (`Compositor::draw_video`, solo en vistas del
  mismo dispositivo) o lo lee acotado (`Videos::frame_for_read`: el pedido o el más cercano que quede, en una
  textura de destino que se reutiliza). La página solo pregunta si el navegador le dijo que ese vídeo está en la GPU
  (`MediaEvent::Decoder`); con vídeo por software no hay ida y vuelta. Las lecturas van solo por su contexto
  (`VIDEO_PIXELS_CTX`) y hay como mucho una en vuelo por página; lo que espera a que arranque el proceso de GPU se
  guarda sin resolver y se resuelve al reintentar.

### 2.8 HEVC por hardware (hecho)

Como Chrome en Windows: HEVC solo se reproduce si la GPU lo decodifica. No hay decodificador de Media Foundation de por
medio (el de HEVC es una extensión de pago); el proceso de GPU habla directamente con `ID3D11VideoDecoder`:

- `rsm-media::hevc` (Rust seguro, sin nada del sistema): unidades NAL, VPS/SPS/PPS, cabeceras de corte, POC,
  conjuntos de referencias de corto y largo plazo, DPB, salida en orden de presentación, superficies, imágenes RASL
  tras un salto y las estructuras de DXVA (`DXVA_PicParams_HEVC`, matrices de cuantización y cortes cortos) escritas
  byte a byte. Todo acotado; probado con un flujo sintético con imágenes B y con 3000 rondas de entradas mutadas y
  2000 de basura, sin pánicos.
- `rsm-sys::gpu::HwDecoder`: crea el decodificador (perfiles HEVC Main y Main 10, NV12 o P010; Main 10 sin probar
  con un vídeo real: el codificador de la GPU que se usa en las pruebas solo genera 8 bits), sus superficies y
  le pasa esos bytes; `Device::supports_hw_codec` dice si el adaptador lo hace.
- El proceso de GPU lo usa con `VIDEO_CODEC_HEVC` por el mismo punto de entrada que H.264
  (`gpu::video::open_decoder`). El proceso de medios demultiplexa el MP4 con Windows (que entrega HEVC con códigos de
  inicio aunque no haya decodificador instalado) y nunca lo decodifica: si no hay GPU, el elemento da «fuente no
  admitida». Un vídeo HEVC sigue en la GPU aunque la ventana pase a GDI un momento; si el proceso de GPU cae, da error
  (no hay a dónde caer).
- Pruebas: `crates/browser/tests/hevc.rs` (40 fotogramas generados por el codificador HEVC de la GPU con un gris
  distinto cada uno: se decodifican todos, en orden y con su gris; y 12 rondas de muestras mutadas sin que el
  controlador caiga) y `hevc_plays_only_on_gpu` en `crates/browser/tests/gpu.rs` (de extremo a extremo, y
  `canPlayType` dice la verdad con y sin GPU).
- Medida (1080p30 a 8,6 Mb/s, mismo método que 4.4): RSmium 16,5 / 15,4 / 18,2 / 14,6 % de un núcleo (mediana 16,0;
  la mayor parte es el proceso de medios: demultiplexar, audio y pasar las muestras) frente a Chrome con aceleración
  sin ventana 17,2 / 13,6 / 18,7 (mediana 17,2). Sin herramientas para verlo, no consta que Chrome sin ventana
  decodificara de verdad el HEVC; su consumo es el mismo que con H.264.
- Color: la matriz y el rango salen de la VUI del SPS (`rsm_media::hevc::VuiColor`: BT.709 y SMPTE 240M, BT.601,
  BT.2020; el rango completo, también) y viajan con cada fotograma (`FromGpu::VideoFrame`) hasta el sombreador de
  NV12 a RGB. Sin VUI, o con una matriz que no se compone (GBR, YCgCo), como Chrome: BT.709 en alta definición y BT.601
  si no. H.264 los toma de Media Foundation (`MF_MT_YUV_MATRIX` y `MF_MT_VIDEO_NOMINAL_RANGE`, que su decodificador
  saca de la misma VUI), con la misma regla si faltan.
- Pendiente: HEVC en Media Source Extensions y extensiones de rango (4:2:2, 4:4:4, 12 bits).

**Punto de entrada para otro códec (VP9 del módulo de WebM)**, sin tocar el resto:

1. Proceso de GPU: `rsmium::gpu::video::open_decoder(codec, width, height, config, device)` devuelve el
   decodificador de Media Foundation para `codec` (`rsm_protocol::gpu::VIDEO_CODEC_*`; `VIDEO_CODEC_VP9` = 2 ya está
   reservado y validado en el protocolo). Debe entregar fotogramas NV12 en texturas DXGI, como `VideoDecoder::h264_gpu`
   (`rsm-sys`), que muestra cómo pasar el dispositivo con `IMFDXGIDeviceManager`. Copias, numeración, composición y
   caída a software no dependen del códec.
2. Proceso de medios: `Source::h264_config` (en `media/player.rs`) da el tamaño y la configuración del flujo; para VP9
   haría falta su equivalente y llamar a `Remote::open` con `VIDEO_CODEC_VP9`.
3. Navegador: hoy solo se pide la GPU si el proceso de GPU anuncia H.264 (`FromGpu::Info::dxva_h264`); un VP9 por
   hardware necesitaría su propio aviso. Ojo: WebM se demultiplexa en el perfil de medios de extensiones, que el
   usuario activa aparte.

## 3. Pruebas del prototipo

`cargo test -p rsm-sys --test gpu`:

| Prueba | Qué comprueba |
|---|---|
| `warp_draws_with_system_compiler` | WARP + `d3dcompiler_47`: compila, crea sombreadores, dibuja y lee el resultado exacto |
| `hardware_draws_with_system_compiler` | lo mismo en la GPU real (se omite sin ella) |
| `compiler_rejects_bad_input` | errores del compilador, punto de entrada, tamaño de fuente, bytecode basura, texturas fuera de límites |
| `shared_texture_crosses_devices` | textura con handle NT de un dispositivo a otro; un handle que no es textura se rechaza |
| `presents_texture_in_own_window` | cadena de intercambio de composición en una ventana propia (sin activarla); la captura muestra la textura |
| `surface_handle_shows_foreign_drawing` | superficie de composición dibujada por un lado y mostrada por el otro, sin D3D en el que muestra |
| `dxva_decodes_like_software` | mismo número de fotogramas y misma imagen que por software; los fotogramas están en la GPU |
| `gpu_sandbox_matrix` | la tabla de 2.5, con todas las comprobaciones de aislamiento |

Un error encontrado al decodificar por DXVA: el decodificador entrega sus muestras de un conjunto fijo de superficies, y
`VideoFrame` las guardaba en el almacén de muestras propias en lugar de devolverlas; a los pocos fotogramas el
decodificador se quedaba sin superficies y dejaba de aceptar entrada. Ahora solo se reutilizan las muestras propias
(arreglo en `media::mf`, también aplicable al camino por software). Y bloquear (`Lock`) un buffer DXGI se queda
esperando: `with_data` lo rechaza y `read_back_gpu` copia la textura.

## 4. Medidas

`medir_gpu` en release. La CPU se cuenta en ciclos de todo el proceso (`QueryProcessCycleTime`, exacto; el tiempo por
ticks de reloj no sirve para trabajos de 1 ms), incluidos los hilos del controlador, y no incluye lo que gasta DWM.
Tres tandas; el equipo tenía otros procesos ocupados, de ahí la dispersión.

### 4.1 Presentar 1920×1080, 240 fotogramas al ritmo del monitor (ms de CPU por fotograma)

| Camino | Tanda 1 | Tanda 2 | Tanda 3 |
|---|---|---|---|
| GDI: copiar a la DIB + `BitBlt` (lo actual, pantalla entera) | 2,55 | 2,29 | 2,92 |
| DirectComposition: subir 8 MB desde la CPU + presentar | 1,67 | 1,73 | 2,22 |
| DirectComposition: textura ya en la GPU (copia) + presentar | 0,49 | 0,51 | 0,58 |
| DirectComposition: componer con sombreador + presentar | 0,66 | 0,61 | 0,64 |
| Solo esperar al refresco (referencia) | 0,03 | 0,02 | 0,02 |

Subir desde la CPU apenas gana a GDI: lo que cuesta es mover 8 MB. La ganancia está en no moverlos (vídeo que ya está en
la GPU) y en subir solo lo que cambia. Con GDI, además, DWM previsiblemente vuelve a subir la superficie de la
ventana, coste que aquí no se mide.

### 4.2 Decodificar H.264 1080p30 (ms de CPU por fotograma, sin copiar los fotogramas)

Vídeo generado de 10 s, 300 fotogramas, con movimiento y ruido (salió a 21 Mb/s, más pesado que el vídeo de
referencia de `docs/estado/medios.md`, de 8 Mb/s):

| | Tanda 1 | Tanda 2 | Tanda 3 | % de un núcleo a 30 fps |
|---|---|---|---|---|
| Software (Media Foundation, 4 hilos) | 11,69 | 11,62 | 12,57 | 35-38 % |
| DXVA (RTX 2060) | 0,75 | 0,79 | 0,66 | 2,0-2,4 % |

### 4.3 Estimación con el vídeo de referencia (37 % hoy)

Hoy: decodificación 27 puntos (unos 14 del decodificador y el resto demultiplexar, audio y copiar cada fotograma a la
memoria compartida) y navegador 10 (convertir NV12 a BGRA y copiar 8 MB por GDI). Con GPU: el decodificador pasa a 1-2
puntos y desaparece la copia del fotograma; demultiplexar y audio siguen (unos 8-10); el navegador pasa de 10 a 1-2
(solo órdenes y la composición de DWM, ya fuera de nuestro proceso). Total estimado: **10-15 % de un núcleo**, frente a
los 20 % que da Chrome con aceleración. Se medirá de verdad en la fase 2.

### 4.4 Medido con el navegador: H.264 1080p30 a 8,6 Mb/s

Vídeo generado por `medios_prueba` (`cargo run --release -p rsmium --example medios_prueba -- v.mp4 <puerto> 1920 1080
30 10`), en bucle y en silencio, ventana de 1600×900 en modo de prueba. CPU de todos los procesos del navegador durante
20 s, con la reproducción ya en marcha, en % de un núcleo (`GetProcessTimes`); no incluye DWM. Tres tandas
intercaladas, en la misma sesión y con el equipo cargado por otros procesos (de ahí que el software salga por encima
del 37 % de `docs/estado/medios.md`):

| | Tanda 1 | Tanda 2 | Tanda 3 | **Mediana** | Reparto típico |
|---|---|---|---|---|---|
| RSmium por software (`--sin-gpu`) | 47,7 | 50,1 | 36,8 | **47,7** | medios 37, navegador 10 |
| RSmium con GPU | 16,5 | 14,1 | 12,8 | **14,1** | medios 8, GPU 4-5, navegador 1,5 |
| Chrome con aceleración, sin ventana | 17,9 | 15,9 | 10,5 | **15,9** | GPU 4-7, navegador 3-6, resto 3-4 |

Con GPU se decodificaron ~28-29 fotogramas por segundo, todos en el proceso de GPU (contadores de `gpu <archivo>` en
el modo de prueba), y no apareció ningún diálogo. Lo que queda en el proceso de medios es demultiplexar, el audio y
copiar cada muestra comprimida al canal. Chrome sin ventana no presenta en pantalla, así que la comparación le favorece
algo.

## 5. WebGL

### 5.1 Arquitectura

Como Chrome con ANGLE, sin ANGLE: el renderer implementa la API de WebGL (estado, validación de argumentos y errores de
GL) y serializa las llamadas en un búfer de órdenes en memoria compartida; el proceso de GPU las vuelve a validar y las
ejecuta sobre Direct3D 11.

- **Sombreadores**: traductor propio de GLSL ES a HLSL, en Rust seguro y **en el proceso de GPU** (el renderer también lo
  pasa, para dar errores a la página sin ida y vuelta, pero el proceso de GPU no se fía de su resultado). Analiza,
  valida contra la especificación de WebGL (límites de bucles e índices en WebGL 1, identificadores reservados, tamaño de
  matrices, profundidad de anidado, nada de recursión) y emite HLSL de modelo 4/5 con comprobación de límites en los
  accesos a matrices. Lo compila `d3dcompiler_47.dll` del sistema (medido: funciona incluso con el sandbox del renderer).
- **Recursos**: buffers y texturas se crean siempre inicializados a cero (no se filtra memoria de vídeo ajena); los
  límites de tamaño y número se fijan por contexto y por proceso; `drawElements` valida el rango de índices contra los
  buffers enlazados (con caché de rangos, como Chrome); `readPixels` y `texImage2D` validan tamaños y formatos.
- **Contexto perdido**: un sombreador que tarda demasiado provoca un reinicio de la GPU (TDR); el proceso de GPU lo ve
  como dispositivo perdido, todos los contextos reciben `webglcontextlost` y, como Chrome, el origen que lo provocó no
  vuelve a obtener contexto en esa sesión tras repetirlo.
- **Orígenes cruzados**: imágenes, vídeos y lienzos contaminados no se pueden subir como textura (`SecurityError`).
  Nada de extensiones de temporización (`EXT_disjoint_timer_query`) para no dar relojes precisos.

### 5.2 Alcance

- **WebGL 1** (OpenGL ES 2.0, GLSL ES 1.00) con las extensiones habituales: `ANGLE_instanced_arrays`,
  `OES_vertex_array_object`, `OES_standard_derivatives`, `OES_element_index_uint`, `OES_texture_float`/`half_float`
  (+`_linear`), `WEBGL_depth_texture`, `EXT_texture_filter_anisotropic`, `WEBGL_compressed_texture_s3tc`,
  `WEBGL_lose_context`, `EXT_blend_minmax`, `EXT_shader_texture_lod`, `WEBGL_draw_buffers`.
- **WebGL 2** (OpenGL ES 3.0, GLSL ES 3.00) después: buffers de uniformes, varios destinos de dibujo, texturas 3D y de
  matrices, enteras, objetos de muestreo, `transformFeedback`, consultas de oclusión, `fenceSync`,
  `texStorage`, `blitFramebuffer`, multimuestreo.
- **Fuera**: WebGPU, `OffscreenCanvas` en workers en una primera versión, y `EXT_disjoint_timer_query`.
- Conformidad: la suite de Khronos (WebGL CTS) como medida, como html5lib para el parser.

### 5.3 Tamaño estimado

| Pieza | Líneas de Rust |
|---|---|
| Traductor GLSL ES 1.00 → HLSL (léxico, preprocesador, análisis, validación, emisión) | 12-16 k |
| Añadidos de GLSL ES 3.00 | 5-8 k |
| Búfer de órdenes, validación y estado de GL en el proceso de GPU (WebGL 1) | 8-12 k |
| Ídem WebGL 2 | 6-10 k |
| Bindings y validación en el renderer (`WebGLRenderingContext`, `WebGL2RenderingContext`) | 6-9 k |
| Pruebas y adaptación a la CTS | 4-6 k |
| **WebGL 1** | **30-43 k** |
| **WebGL 2 además** | **15-24 k** |

### 5.4 Conexión con el proceso de GPU (hecha)

```
renderer --ToBrowser::Gl {page, doc, ctx} (300)--> navegador (rsm-host: graphics/webgl.rs) --ToGpu::GlCommands {context}-->
proceso de GPU: rsm_webgl_gpu::Server por contexto, sobre el mismo dispositivo y el mismo hilo que la composición
<--FromGpu::GlReply {context}-- navegador --ToRenderer::Gl {ctx} (300)--> hilo lector del renderer --> la llamada que espera
```

- Contenido de los mensajes: `rsm_webgl::gl::remote` (peticiones: trozo de órdenes, lectura de píxeles por franjas,
  franja del fotograma, reinicio; respuestas: `Ok`, `Lost`, píxeles, `NoPixels`, `Rejected`). Cada mensaje cabe en
  `MAX_GL_COMMANDS`; el flujo de órdenes se trocea por cualquier byte y el proceso de GPU lo reensambla con límite.
- El navegador reparte los números de contexto del proceso de GPU (la página nunca los ve), limita 16 contextos por
  página (el proceso de GPU, 256 en total) y no mira dentro de los mensajes. `ToBrowser::Gl` con `ctx` 0 y sin datos
  pregunta si hay WebGL: con la GPU desactivada, sin dispositivo o tras tres caídas, la respuesta es no y las
  interfaces de WebGL no existen en la página.
- Nunca hay espera sin fin: sin proceso de GPU (o si muere con contextos abiertos) el navegador contesta `Lost` y la
  página recibe `webglcontextlost`; mientras el proceso arranca (incógnito, relanzamiento) los mensajes esperan en el
  navegador, en una cola acotada (`MAX_WAITING`, y por renderer), lo que dure el arranque: no tiene tope de reloj sino
  el de progreso y CPU del propio arranque (ver «Arranca despacio»), y si falla se contesta `Lost`. El arranque va en
  su propio hilo: el hilo de la interfaz no lo espera nunca, solo el renderer que hizo la llamada. El renderer espera
  cada respuesta sin plazo de reloj; si el canal con el navegador se corta, sus esperas acaban en el acto.
- `Rejected` (órdenes mal formadas o que no pasan la validación del estado de GL): el renderer miente y el navegador lo
  expulsa. Una respuesta de un contexto que no se abrió hace que el navegador dé por roto el proceso de GPU.
- Incógnito usa su propio proceso de GPU. Un contexto del proceso anterior a una caída no se reutiliza: la página lo
  pierde y, si cancela el evento, lo restaura en el nuevo.
- Memoria: 1 GiB de buffers, texturas y renderbuffers por contexto (`MAX_CONTEXT_BYTES`), 16 contextos por página y el
  límite de memoria del proceso de GPU. Los lienzos por defecto y las imágenes presentadas de la capa de todos los
  contextos del proceso comparten un presupuesto de 2 GiB (`rsm_webgl_gpu::Budget`): el lienzo por defecto siempre
  cuenta; si la imagen presentada no cabe, `Snapshot` responde `NoPixels` y el lienzo sigue por la lectura de siempre.
  **Límite conocido:** el presupuesto es del proceso de GPU, no de cada sitio (el proceso de GPU no sabe de sitios): un
  sitio con muchos lienzos grandes (16 por página, en varias pestañas) puede gastarlo y los lienzos de otros sitios
  pierden la capa y vuelven a la lectura por fotograma. Se pierde rendimiento, no contenido ni memoria fuera del tope.
- Al cambiar de documento (la página o un marco), el navegador cierra en el proceso de GPU los contextos del
  documento anterior (`retire_gl`): no siguen ocupando memoria ni contando para los 16 de la página.
- Vídeo en WebGL: `VideoTexture` (copia de GPU a GPU del fotograma a una textura) solo se resuelve para un vídeo de la
  página o con CORS (`MediaHub::gpu_texture_frame`); de otro origen sin CORS (respuesta opaca) el navegador no da el
  fotograma aunque un renderer comprometido lo pida (la página ya recibe `SecurityError`). `VideoPixels` (los píxeles
  para el lienzo 2D, que los dibuja y queda contaminado) sí los da, como Chrome. **Límite conocido del modelo, no un
  agujero:** como en Chrome, donde ORB deja pasar los medios de otro origen al renderer, un renderer comprometido puede
  llegar a los píxeles de un vídeo sin CORS que su página reproduce (por `VideoPixels`, o directamente con el vídeo por
  software, cuyos fotogramas ya recibe para pintarlos). Lo que protege a la página honesta es el lienzo contaminado.
- **Capa de composición (hecha).** Un lienzo de un `<canvas>`, con la ventana presentando por
  el proceso de GPU, no se lee: al acabar cada tarea que lo dibujó, el renderer manda `Request::Snapshot`, el proceso
  de GPU copia el lienzo por defecto a una textura propia del contexto (lo presentado; sin `preserveDrawingBuffer`
  el lienzo queda borrado) y la página deja un hueco transparente donde va el lienzo, como con el vídeo:
  `ToBrowser::VideoLayers` lleva también `gl: Vec<GlRect>` (número de contexto del renderer, destino y parte visible)
  y el navegador lo pasa como `GlLayer` en `ToGpu::Present`, que lo compone debajo de la página, volteado. Al reenviar
  un `Snapshot` el navegador vuelve a presentar aunque la página no cambie (`PageEvent::GlFrame`).
  - Opaco (`alpha: false`): se toma con alfa 1 (tapa lo de debajo, diga lo que diga su textura).
  - Con alfa (`alpha: true`, lo normal en WebGL: three.js, mapas, juegos): como el quad con mezcla de viz en Chrome,
    pero sin pintar la página en dos partes. Al abrir el hueco, el grabador mira qué hay debajo en lo ya grabado
    (`Recorder::gl_hole`): si es un color liso y opaco (el fondo de la lista, o el de la última caja de color opaco,
    sin capas ni recortes con forma, que cubre entero el lienzo y está en su mismo espacio de desplazamiento), lo
    manda con la capa (`GlRect.backdrop`, `0xRRGGBBFF`). El proceso de GPU dibuja en la zona visible ese color, encima
    el lienzo mezclado con alfa premultiplicado (o premultiplicándolo antes con `premultipliedAlpha: false`; cómo lo
    lleva lo dice el propio contexto, `Server::layer`, no la página), y encima la página con su hueco. Lo que la
    página pinta encima del lienzo sigue encima. Si debajo no hay un color liso (un degradado, una imagen, texto, un
    vídeo), el hueco no se abre y el lienzo se pinta en la página como antes; lo vuelve a intentar pasado un rato
    que se dobla con cada rechazo seguido (de 60 a 3840 tareas), porque la página puede cambiar.
  - Orden con el vídeo: cada lienzo dice cuántos de los vídeos de la lista van debajo (`after`, en el orden en que la
    página los pinta; el navegador lo recuenta entre los que de verdad manda a la GPU), y el proceso de GPU intercala
    los quads en ese orden.
  - Seguridad: el hueco solo se abre si cabe en lo que el navegador acepta (lado de 16384 como mucho y origen dentro
    de -16384..=32768, `hole_fits`); si no, el lienzo o el vídeo se pinta en la página, y un hueco que al desplazarse
    sale de ahí no se nombra. El navegador tampoco pasa al proceso de GPU un destino que, ya en la ventana, no aceptaría
    (si no, rechazaría la presentación entera). El renderer solo nombra sus números de contexto; el navegador los traduce a los del proceso de GPU solo
    para contextos de esa página, de ese renderer, del perfil y del proceso de GPU actuales y no perdidos
    (`GlRoutes::layers`), y recorta la parte visible a la de la página. El proceso de GPU solo compone un contexto
    suyo, vivo y con algo presentado (`Server::layer`), con alfa solo sobre un fondo opaco, una textura RGBA8 de un nivel, sin multimuestreo y de
    su mismo dispositivo (`gl_layer_usable`; si no, el dibujo falla antes de borrar nada), y recorta a la superficie.
  - Sin capa, como antes: lienzos con alfa sin un color liso debajo, dentro de un giro, de
    una capa con opacidad o de un marco, `OffscreenCanvas`, y la ventana por GDI. El navegador le dice a la página si su
    ventana presenta por GPU (`ToRenderer::GlLayers`); al pasar a GDI, o si el hueco no se pudo abrir, el lienzo
    deja la capa en el acto y vuelve a entregar su imagen (`Request::Shown`, lo último presentado, por franjas).
    `drawImage` y `texImage2D` de un lienzo con capa también leen así lo presentado, solo cuando se piden.
  - Contexto perdido: la capa se va y el lienzo queda vacío (como en Chrome). Un cambio de tamaño cambia la capa.
  - Medido (1920×1080 a pantalla completa, 60 fps, RTX 2060, mediana de 3 frente a 2 de Chrome; CPU por fotograma
    del navegador más el renderer, y total con el proceso de GPU):

    | Lienzo | RSmium antes | RSmium con capa | Chrome |
    |---|---|---|---|
    | opaco | (la misma lectura que con alfa) | 0,93 ms (total 1,98) | 1,78 ms (total 3,83) |
    | con alfa | 16 fps, 55,5 ms (total 74) | 0,80 ms (total 1,80) | 1,37 ms (total 2,9, a 56,5 fps) |
- Pruebas de extremo a extremo: `cargo test -p rsmium --test webgl` (GPU normal e incógnito con captura, GPU
  desactivada, proceso de GPU que cae al recibir órdenes de WebGL, una página real de three.js comparada con Chrome y
  `opaque_canvas_is_a_gpu_layer`: lienzo opaco como capa, con captura, copia entre fotogramas, cambio de tamaño y
  pérdida del contexto; `alpha_canvas_is_a_gpu_layer_over_a_solid_backdrop`: con alfa, premultiplicado o no, mezcla
  sobre el fondo, caja encima y vuelta a la página sobre un degradado).

## 6. Fase 2 (hecha)

| Paso | Contenido | Líneas estimadas | Estado |
|---|---|---|---|
| 1 | `sandbox::gpu_config` y `verify_current_gpu` con el perfil de 2.5; proceso de GPU con latido, relanzamiento y caída a software | 1,5-2 k | hecho (2.4, 2.5) |
| 2 | Protocolo navegador ↔ GPU con validación completa (2.2) y pruebas de mensajes hostiles | 1-1,5 k | hecho |
| 3 | Composición en el proceso de GPU: subir zonas dañadas, capas, NV12→RGB por sombreador; el navegador pasa de GDI a `SurfaceView` y vuelve a GDI si algo falla | 2,5-3,5 k | hecho; capas de vídeo y de lienzos WebGL, opacos o con alfa sobre un color liso (5.4) |
| 4 | Vídeo por DXVA en el proceso de GPU, con paquetes desde el proceso de medios y cambio a software en caliente | 1,5-2,5 k | hecho: H.264 (2.7) y HEVC (2.8), con la matriz de color de la VUI |
| 5 | Ajuste de usuario, página de estado de la GPU, lista de bloqueo | 0,5-1 k | hecho; el estado se ve en Configuración (no hay página aparte) |
| | **Total** | **7-10 k** | |

Abierto después de la fase 2: VP9 por hardware (en curso), HEVC en Media Source Extensions, extensiones de rango de
HEVC, plano de superposición para el vídeo a pantalla completa, filtro de win32k del proceso de GPU, y la capa de un
lienzo con alfa sobre algo que no es un color liso (5.4).

El rasterizado de páginas en la GPU (lo que haría que una página compleja tardara menos en pintarse) no está en la
fase 2: `rsm-gfx` rasteriza en paralelo por CPU en 1,9 ms una pantalla de texto denso, y la lentitud percibida al
cargar páginas viene antes, de estilo, layout y scripts.
