# Estado

| Crate | Estado |
|---|---|
| dom | Árbol en arena con ids generacionales, recorridos iterativos, árboles de sombra con slots y árbol aplanado, y pruebas |
| html | Parser HTML completo (tokenizador, construcción del árbol, fragmentos, serialización, codificaciones) |
| url | URL Standard completo, IDNA, orígenes y sitios (Public Suffix List) |
| sys | Ventanas con marco propio, IPC, memoria compartida, sandbox del renderer y de medios, TLS (Schannel), CNG, DPAPI, Media Foundation y WASAPI; prototipo de Direct3D 11, DirectComposition y DXVA |
| codec | inflate, zlib, gzip, brotli (de una vez y en streaming), compresor deflate, CRC32, Adler32, base64 |
| image | PNG y APNG, JPEG, GIF, WebP, BMP e ICO; animaciones bajo demanda; codificador PNG |
| net | HTTP/1.1 y HTTP/2 sobre TLS, cookies, caché, HSTS, CORS y políticas de privacidad |
| text | Fuentes OpenType (TrueType, CFF, variables, color, WOFF/WOFF2), base de fuentes, shaping, bidi, saltos de línea y rasterizado de glifos |
| gfx | Display list con formato binario validado y rasterizador por software en paralelo, por tiles y por zonas dañadas |
| css | Parser, selectores nivel 4, cascada con capas, valores computados, invalidación, CSSOM básico y hoja UA |
| js | ES2023 en scripts y módulos ES: parser, bytecode, VM, GC propio, builtins, RegExp e `Intl`; API para clases y funciones del anfitrión |
| protocol | Mensajes binarios entre navegador y renderer, con validación completa al decodificar |
| rsmium | Interfaz, perfil, descargas, incógnito, un renderer en sandbox por sitio y un proceso de GPU aislado que presenta las ventanas |
| media | Estado de `<audio>` y `<video>`, detección de formatos, MP4 fragmentado para MSE, conversión de color, composición bajo la página y memoria compartida de los reproductores |
| layout | Bloque, inline, flotados, posicionamiento, flexbox, tablas, grid y multicolumna básica; incremental, con hit testing y orden de pintado |
| webapi | API web para scripts y módulos (grafos, mapas de importación, `import()`): DOM, Shadow DOM, custom elements, eventos, bucle de eventos, CSSOM, fetch, XHR, formularios y almacenamiento |
| webgl | Compilador de GLSL ES 1.00 a HLSL (preprocesador, análisis, validación de WebGL, enlace), estado de GL de WebGL 1 validado y flujo de órdenes |
| webgl-gpu | Ejecutor de órdenes de WebGL sobre Direct3D 11 y servidor de contextos para el proceso de GPU |
| idb | IndexedDB del navegador: claves y rangos del estándar, mensajes validados, transacciones con su planificación, cursores, registro en disco cifrado con compactación y cuotas |
| engine | Motor de páginas: carga progresiva, pintado, imágenes, fuentes web, SVG básico, interacción, formularios, animaciones CSS y scripts clásicos y de módulo |

## html

Conformidad medida con html5lib-tests: tokenizador 7042/7042; construcción del árbol 1788/1792.
Los 4 fallos son casos `<?...` que el estándar actual trata como instrucciones de procesamiento.

No soportado:
- Codificaciones CJK heredadas (gbk, gb18030, big5, euc-jp, iso-2022-jp, shift_jis, euc-kr): esas páginas se leen como windows-1252.
- Sanitizer. El análisis especulativo (pedir lo que viene detrás de un script que bloquea) lo hace el motor (ver engine). El Shadow DOM declarativo (`<template shadowrootmode>`) sí se analiza, salvo en el
  análisis de fragmentos (como en el estándar; no hay `setHTMLUnsafe`).
- Los custom elements no se construyen al crearlos el parser: se mejoran al empezar la siguiente tarea (ver webapi).
- Informe de errores de parseo.
- A partir de 512 elementos abiertos, el contenido más profundo se aplana como hermanos.

## url

Conformidad medida con los datos de web-platform-tests: urltestdata 987/987, setters 284/284,
toascii 87/87, IdnaTestV2 2675/2675.

No soportado: consultas con codificación distinta de UTF-8.

## sys

El sandbox se comprueba con un proceso hijo real: sin red (tampoco loopback), sin acceso a la carpeta
del usuario, sin crear ni abrir procesos y sin portapapeles; solo IPC y memoria compartida.
La validación de certificados TLS no se puede desactivar; la revocación se comprueba con fallo suave.

Prototipo de GPU (`gpu`, sin usar aún por el navegador): dispositivo Direct3D 11, sombreadores compilados con
`d3dcompiler_47.dll`, texturas y superficies de composición compartidas entre procesos y presentación por
DirectComposition; diseño, tabla de compatibilidad con el sandbox y medidas en `docs/GPU.md`.

No soportado o pendiente:
- Gestos de touchpad de precisión (sin fases ni inercia) y arrastrar y soltar que no sea de archivos.
- Certificados de cliente, pinning y Certificate Transparency.
- La renegociación de TLS 1.2 no está probada contra un servidor real.
- El renderer no recibe las rutas del perfil en su entorno, pero sí la del ejecutable, que puede contener el nombre de usuario si se instala en su carpeta.
- Mica, color de título y bordes solo en Windows 11.

## Medios

`<audio>`, `<video>` y `Audio()` con descarga progresiva, búsqueda, controles nativos (ratón, teclado y pantalla completa),
indicador de sonido y silencio por pestaña. Los códecs son los de Windows; `canPlayType` responde según lo que un proceso de
medios consigue crear de verdad al arrancar. En un Windows 11 con las extensiones VP9, AV1 y Web Media instaladas:

| | Se reproduce |
|---|---|
| MP4 | H.264, AAC, MP3 |
| WebM | VP8, VP9, Opus: solo si el usuario activa «Permitir vídeo WebM/VP9 con un aislamiento menor» (apagado por defecto) |
| Sueltos | MP3, AAC (ADTS), WAV, FLAC |
| No | HEVC, AV1, Vorbis, Ogg, HLS, DASH |

Aislamiento del proceso que decodifica, comprobado con un hijo real tras decodificar un vídeo: sin red (tampoco loopback), sin
leer ni listar archivos del usuario, sin crear procesos, sin win32k, sin código dinámico y solo con binarios de Microsoft.
Relajaciones respecto al renderer, todas en `sandbox::media_config`:
- Ambos perfiles: capacidad `registryRead` (lectura del registro de la máquina). Sin ella `MFStartup` devuelve `E_NOTIMPL`.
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
misma sesión (`docs/GPU.md`, 2.7 y 4.4). Con el vídeo dentro de una transformación o capa, o en incógnito, sigue por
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
de `avcC` y AudioSpecificConfig. `MediaSource.isTypeSupported` responde según eso: `true` para MP4 con H.264 y AAC si el sistema
los decodifica, `false` para WebM, VP9, HEVC, AV1, Opus o E-AC-3 (así YouTube elige H.264 y AAC). Probado con dos pruebas
extremo a extremo (vídeo y audio juntos y en dos `SourceBuffer`, a trozos que parten las cajas, salto, `remove`, volver a
añadir, `endOfStream`, la imagen en pantalla y el audio en el sumidero) y en www.youtube.com: tras rechazar las cookies, «Big
Buck Bunny 60fps 4K» se reproduce con imagen y sonido (al sumidero nulo) y avanza al ritmo del reloj; en la consola solo hay
avisos propios de YouTube (`Polymer::Attributes: couldn't decode Array as JSON`). Limitaciones:
- Solo MP4 fragmentado con H.264 (`avc1`/`avc3`) y AAC. Nada de WebM en MSE, ni contenido cifrado (EME), ni `ManagedMediaSource`
  ni `MediaSource` en workers (`canConstructInDedicatedWorker` es `false`).
- Los eventos de cada `appendBuffer` y `remove` salen en una sola tarea. El audio que cruza la ventana de añadido se descarta
  entero, sin recortar. El modo `sequence` solo encadena grupos. Todas las pistas con datos cuentan como activas.
- La expulsión por cuota solo quita lo que queda más de 10 s por detrás del instante actual. `setLiveSeekableRange` no cambia
  `seekable`.
- Cambiar de codec con un segmento de inicialización nuevo recrea el decodificador; `changeType` solo admite MP4. Añadir un
  `SourceBuffer` después de que todos tengan pistas no se admite (`QuotaExceededError`).
- Una URL `blob:` de un `Blob` (no de un `MediaSource`) como fuente de un medio no se reproduce.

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
  script lo ocupe (hay una prueba). Dentro de una transformación o de una capa (opacidad, filtros, mezclas) aún se dibuja como
  una imagen desde el hilo de la página. El hueco solo se abre cuando ya hay un fotograma: hasta entonces un vídeo sin
  `poster` no tapa lo que tiene debajo.
- Un archivo puede atascar para siempre el analizador de Windows: a los 10 s sin avanzar (sin contar la red) el elemento recibe
  `error`, y ese hilo queda ocupado hasta que el proceso de medios termina.
- Hasta que termina la comprobación de formatos (unas décimas al arrancar), `canPlayType` supone H.264, AAC, MP3 y WAV.
- La latencia de salida (unos 120 ms en cola) no se descuenta más allá de lo que informa WASAPI, y la sincronía no se ha medido
  con un dispositivo real: las pruebas usan un sumidero nulo.

## codec

Contrastado con implementaciones independientes de brotli y zlib: 1518 casos de descompresión y 200 de compresión.

No soportado: brotli de ventana grande y zlib con diccionario preestablecido.

## image

Contrastado con un decodificador independiente: PNG, GIF, BMP, ICO y WebP coinciden; JPEG dentro de ±3 por canal.

No soportado o pendiente:
- JPEG aritmético, jerárquico, sin pérdida y de 12 bits.
- Perfiles de color ICC (PNG, JPEG, WebP); de PNG solo se expone gAMA.
- La decodificación reducida de JPEG difiere de otras implementaciones en bordes duros.
- Los límites acotan el lienzo, no todos los buffers internos (JPEG y WebP sin pérdida usan memoria adicional).
- Velocidad de decodificación por debajo de las bibliotecas de referencia (libjpeg-turbo, zlib), medida a
  1920×1080 en un hilo: JPEG 4:2:0 al 40 %, JPEG progresivo al 60 % y PNG al 64 %. WebP y GIF van a la par.
  Pendiente de optimizar con datos de perfilado cuando el navegador cargue páginas reales.

## net

Probado con servidores locales hostiles (cabeceras infinitas, bombas de compresión, HTTP/2 malformado).

WebSocket (RFC 6455, `ws:` y `wss:`; `ws.rs` y `wsframe.rs`): un hilo por conexión, sobre HTTP/1.1 (ALPN `http/1.1`, sin
proxy HTTP/2). Apretón de manos con `Sec-WebSocket-Key` aleatoria de CNG y comprobación de `Accept` (SHA-1 de CNG),
subprotocolos (el servidor solo puede elegir uno pedido), tramas de texto y binarias con fragmentación (los mensajes
salientes de más de 256 KiB van en fragmentos, leyendo entre uno y otro para no bloquearse con un eco), ping/pong, cierre
con código y motivo (códigos de cierre y UTF-8 validados), enmascarado de todas las tramas del cliente con máscara nueva
por trama, UTF-8 estricto en los textos y `permessage-deflate` (sin contexto compartido en ningún sentido, acordado en el
apretón de manos; el cliente nunca comprime lo que envía). Mismas políticas que `fetch`: contenido mixto, puertos vetados,
HSTS, protección de red local sobre la IP resuelta, cookies con sus reglas de terceros (también se guardan las de
`Set-Cookie` del 101) y `ws:` solo hacia loopback o hosts que el usuario autorizó. Límites: 16 MiB por mensaje (ya
descomprimido: tope contra bombas) y por trama (la longitud declarada se compara antes de reservar nada), 16 MiB en cola de
salida y de entrada (con la de entrada llena se deja de leer del socket), 512 conexiones, 30 s para una trama a medias,
5 s de espera del cierre y plazos de DNS, conexión y respuesta de `Config`. Probado contra un servidor local propio con
tramas hostiles (enmascaradas, reservadas, longitudes absurdas, UTF-8 inválido, cierre inválido, bomba de descompresión).

No soportado o pendiente:
- HTTP/3 y autenticación HTTP. Las respuestas 206 no se guardan en caché.
- Prioridades: se envía la cabecera `priority` (RFC 9218) como Chrome (documento, hojas y fuentes antes que scripts, y
  estos antes que imágenes), pero el cliente no reordena sus propias peticiones ni las conexiones HTTP/1.1.
- Cuerpos de subida en streaming y progreso de subida.
- Lista de precarga HSTS, ORB/CORB y Client Hints.
- Cookies particionadas (CHIPS): la clave es solo el sitio de nivel superior, sin el bit de antecesor de otro sitio que
  añadió Chrome. Tope de 180 cookies y 10 KiB por sitio en cada partición.
- Proxy del sistema: solo proxy HTTP explícito, y con proxy no se aplica la protección de red local.
- HTTPS primero se aplica también a las direcciones IP que no son de loopback.
- Las entradas HSTS guardadas por versiones anteriores no tienen fecha: solo se borran al borrar desde siempre.

## text

Conformidad con los archivos de prueba de Unicode 17.0: grafemas, palabras, saltos de línea y bidi al 100 %.

No soportado o pendiente:
- Shaping de escrituras índicas, jemer y birmano; saltos de línea de tailandés, lao y jemer.
- Hinting (el texto se dibuja en escala de grises sin hinting) y texto vertical.
- Emoji en formatos `sbix`, `CBDT` y `SVG`; variaciones de COLRv1; `MVAR` y `avar` v2.
- Con `font-optical-sizing: auto` el eje `opsz` sigue al tamaño de letra; ningún otro eje se ajusta solo.
- Colecciones dentro de WOFF2. La reconstrucción de `glyf` en WOFF2 y CFF2 con `blend` no están probados con archivos reales.
- Las fuentes del sistema se usan mapeadas desde su archivo (solo ocupa memoria lo que se consulta y lo comparten
  todos los procesos); las fuentes web siguen enteras en memoria, dentro de un presupuesto.

## gfx

Cifras medidas a 1920×1080 con texto denso (13 000 glifos): 1,9 ms por fotograma con 16 hilos y 5,7 ms con uno.

No soportado o pendiente:
- Sin aceleración por GPU: todo el rasterizado es por software (la composición por GPU está diseñada en `docs/GPU.md`).
- Bordes `dotted`, `dashed`, `groove` y `ridge` aproximados; las uniones de trazos pueden oscurecerse ligeramente.
- Los glifos de color rotados o sesgados se dibujan como contorno en el color del texto.

## css

Cifras con 50 000 elementos y 5 000 reglas: primer cálculo 400 ms, cambio de clase en un elemento menos de 0,1 ms,
777 bytes de estilo por elemento. `:visited` solo afecta a colores de pintura y nunca es visible para los scripts.

No soportado o pendiente:
- `@property`, `@counter-style`, `@scope`, `@starting-style`; `style()` y `scroll-state()` en `@container`.
- `mask-mode` (las máscaras solo usan el canal alfa), propiedades SVG, `zoom`, `scroll-snap-*`, `contain`, `text-emphasis`, shapes; de `font-variant` solo `caps`.
- Colores relativos, `attr()` fuera de `content`, `path()` en `clip-path`, `dir=auto`.
- Estilos encapsulados: hojas por árbol de sombra (`<style>` y `adoptedStyleSheets`), `:host`, `:host()`,
  `:host-context()`, `::slotted()`, `::part()` y orden de los contextos de encapsulado; la herencia sigue el árbol
  aplanado. Sin `exportparts`. Las dependencias de las hojas de sombra no se registran: un cambio en un elemento de un
  árbol de sombra, anfitrión o asignado a un slot recalcula su subárbol; `:host-context()` no se invalida al cambiar
  los ancestros del anfitrión.
- Los valores se releen normalizados (`red` como `rgb(255, 0, 0)`), no como se escribieron.
- Invalidación acotada: un cambio de clase, id o atributo recalcula solo los elementos que pueden ser sujeto de los
  selectores afectados (`.abierto .menu` en `<html>` recalcula los `.menu`); un estado (`:hover`...) pedido junto a un
  nombre solo afecta a quien lo tiene; dentro de `:has()`, solo a las posibles anclas entre los ancestros y sus hermanos
  anteriores; una hoja nueva o retirada cuyas reglas exigen todas algún nombre, solo a esos elementos. Recalculan todo:
  `:has()` anidados o seguidos de `+`/`~`, hojas con `@font-face`, `@keyframes`, capas, importaciones o anidamiento, y
  reglas cuyo sujeto no exige nombre (`*`, `:root`) cuando cambia algo de lo que dependen.
- Insertar o quitar texto solo afecta a `:has()` si hay `:empty` dentro de él. Si a un elemento solo le cambia lo que
  no se hereda, de sus hijos se recalculan los que lo piden con `inherit`.
- En árboles de profundidad extrema, los selectores con búsquedas largas dejan de coincidir al agotar su presupuesto.

## js

Conformidad medida con test262 (`language`, `built-ins` y `annexB`): 40 193 de 40 299 pruebas aplicables (99,74 %),
incluidas las de módulos, `import()`, `import.meta`, `await` de nivel superior y módulos JSON.
Contando como fallo las 8 698 omitidas por características no soportadas, 82,03 %. Sin compilación JIT, por seguridad:
el renderer prohíbe el código dinámico, así que el cálculo intensivo será bastante más lento que en Chrome.

`Intl` (ECMA-402): 1 007 de 1 075 pruebas aplicables de `intl402` (93,67 %); contando como fallo las 2 346 omitidas (casi
todas de `Temporal`), 29,44 %. Contrastado además con Chrome 159 en 1 539 expresiones propias: 1 520 coinciden y las
otras 19 están en `crates/js/tests/intl/diferencias.txt`. Incluye `Locale`, `Collator`, `NumberFormat`, `DateTimeFormat`,
`PluralRules`, `RelativeTimeFormat`, `ListFormat`, `DisplayNames`, `Segmenter` y los métodos `toLocale*` y `localeCompare`.
- Idiomas: es (es-419, es-MX), en (en-GB), fr, de, it, pt (pt-PT), ca, gl y eu. Una variante regional sin datos usa la más
  cercana; un idioma sin datos, el del navegador o `en-US`, y `supportedLocalesOf` no lo anuncia. Gallego y euskera no
  están contrastados: Chrome no trae sus datos.
- Datos: CLDR 48.1 y Unicode 17 en 535 832 bytes dentro del ejecutable, generados por `crates/js/tools/gen_intl.py`. Se
  leen sin copiarlos y solo si la página los usa. Los objetos de `Intl` añaden 19 KiB de heap y unos 0,05 ms a cada runtime
  (de 312 a 331 KiB y de 0,54 a 0,60 ms).
- Privacidad: el idioma es el de `navigator.language` y el nombre de la zona se deduce de la tabla de `Date`: se anuncia la
  primera de las que comparten reglas (`Europe/Madrid` para toda Europa central), o `Etc/Unknown` si no encaja ninguna.
- Varios realms por runtime, cada uno con su global e intrínsecos; una función corre en el suyo. Las pruebas `cross-realm`
  de test262 (que la cifra de arriba omite): 156 de 164 y las de `intl402`, 10 de 10. Hasta 4 096 realms en la vida de un
  runtime. Uno retirado sigue funcionando mientras se alcance algo suyo desde fuera y el recolector lo suelta cuando no; lo que
  el anfitrión guarda de él (raíces y clases) no lo mantiene vivo.

No soportado o pendiente:
- Módulos: `import defer`, `import source` y los de texto o bytes. Un módulo vive tanto como el runtime.
- `Intl`: `DurationFormat`, `getWeekInfo` y similares de `Locale`, calendarios distintos del gregoriano, dígitos no latinos
  y variantes de colación; fuera de latín, griego y cirílico se ordena por punto de código. `Segmenter` no usa diccionarios
  (chino, japonés, tailandés). Zonas: la local, UTC, desplazamientos fijos y unas sesenta zonas IANA cuya regla actual se
  aplica a cualquier fecha; las demás dan RangeError. Sin las mayúsculas propias del turco, azerí y lituano.
- `SharedArrayBuffer`, `Atomics`, `FinalizationRegistry` y `ShadowRealm`. Con varios realms: el prototipo de generadores
  y funciones cuando `prototype` no es un objeto, y el realm de algunos errores de constructores derivados.
- Casi todo lo posterior a ES2023: ayudantes de iteradores, operaciones de conjuntos, buffers redimensionables, `Temporal`.
- RegExp: cadenas multicarácter en clases `v` y algunas propiedades Unicode.
  Sí están `RegExp.$1`…`$9`, `input`, `lastMatch`, `lastParen`, `leftContext` y `rightContext` (los usan detectores de
  navegador como Detectizr), sin el matiz de realms y subclases de la propuesta: test262 sigue omitiendo `legacy-regexp`.
- `Date` aplica la tabla de cambios de hora que le dé el anfitrión; sin ella, un desplazamiento fijo.
- El límite de memoria es una estimación del motor, no contrastada con la RAM real del proceso.

## rsmium

Medido en release: arranque en 64 ms; 14 MB de memoria privada en reposo y 50 MB con 10 pestañas
(medido antes de conectar el motor de páginas).

JavaScript se puede desactivar en Configuración (general) y por sitio desde la información del sitio; las páginas
internas no pasan por el renderer y nunca ejecutan scripts. Lo que los scripts necesitan del navegador:
- Cookies y `localStorage`: copia en el renderer, enviada con cada documento; las escrituras se aplican a la copia y las
  valida el navegador. Las cookies se vuelven a pedir tras cada escritura y cada petición de red.
- Diálogos: `alert` se muestra sin bloquear; `confirm` devuelve `false` y `prompt` `null` al momento. `beforeunload` no retiene.
- Zona horaria: tabla de cambios de hora de 40 años antes y después del actual; fuera de ahí, el desplazamiento del extremo.
- Enlaces visitados: cada sitio solo ve los que él mismo llevó a seguir (por sitio de nivel superior y origen, en memoria).
- Aleatoriedad y resúmenes: CNG dentro del renderer, comprobado en el sandbox real.
- Un script colgado se corta a los 20 s, y la consola dice dónde estaba; a los 8 s el navegador ya ofrece esperar o salir.
  Heap de 384 MB por página. Los errores sin capturar llegan a la consola con su traza, como en Chrome.

Cookies de terceros (bloqueadas por defecto), como en Chrome:
- Las particionadas (`Partitioned`, que exigen `Secure`) se aceptan de terceros y solo se ven bajo el mismo sitio de
  nivel superior, por red y en `document.cookie` de los marcos.
- Excepción por sitio de nivel superior desde la información del sitio o el indicador del omnibox (el ojo, que aparece
  cuando a una página se le bloqueó alguna cookie de terceros que se intentó usar): recarga la pestaña y vale para las
  peticiones, `document.cookie` de los marcos y su `localStorage`, que pasa a ser el de su propio sitio. Se guarda en
  el perfil; la de incógnito acaba con la sesión. Lista y borrado en Configuración.
- Storage Access API en marcos: `document.hasStorageAccess()` y `requestStorageAccess()`. Lo decide el navegador:
  pregunta al usuario la primera vez por par (sitio incrustado, sitio de nivel superior), solo con un clic o tecla
  reciente en el propio marco; recuerda la respuesta (también la negativa), que se lista y se quita en Configuración.
  Con permiso recordado se concede sin gesto. Da acceso a las cookies sin particionar de uso entre sitios del documento,
  en `document.cookie` y en sus peticiones a su propio sitio; no a su `localStorage` (como `requestStorageAccess()` sin
  argumentos en Chrome).
- Borrar datos de navegación tiene una casilla aparte, «Permisos y excepciones de sitios», que borra los permisos, las
  excepciones de cookies y las decisiones de acceso al almacenamiento; «Cookies» ya no borra los permisos.

Historial y cache de ida y vuelta:
- Volver a otra entrada del mismo documento (fragmentos, `pushState`, el visor de imágenes de Wikipedia) no recarga:
  `popstate` con el estado de esa entrada (y `hashchange` si solo cambia el fragmento), y el desplazamiento con que se
  dejó.
- Las páginas con marcos no entran en la cache de ida y vuelta (sus marcos viven en otros procesos).
- Al salir de un documento, su página queda viva y congelada en el proceso de su sitio (sin tareas, temporizadores ni
  red) y volver atrás o adelante la muestra en un fotograma, con `pagehide`/`pageshow` y `persisted`. Presupuesto: las 2
  más recientes por pestaña, 6 en total, 10 minutos, y ninguna con menos de 1 GB libre o más del 80 % de memoria en uso
  (con poca memoria se vacía antes de descartar pestañas). Solo en memoria y por pestaña: cerrar la pestaña o la ventana
  (también de incógnito) o borrar datos la vacía.
- No entran, como en Chrome: documentos con `Cache-Control: no-store`, sin terminar de cargar, con peticiones en curso
  (también `fetch`/XHR), con reproductores de medios abiertos, con workers o con oyentes de `unload`; tampoco al recargar
  ni al sustituir la entrada, ni las páginas internas o de error.
- Mientras la página nueva no pinta, se sigue viendo la imagen de la anterior (como mucho 5 s).
- Entrada: el renderer atiende la entrada del usuario antes que la red y los avisos de sus hilos (como las tareas de
  entrada de Chrome). Un clic en Wikipedia tras cargar se atendía en 0,6-1,1 s; ahora en 16-60 ms.

No soportado o pendiente:
- `document.referrer` sale de la navegación con su política (vacío al volver atrás o recargar); `history.length` es el
  de la pestaña, con un máximo de 50. `sessionStorage` se pierde si la pestaña cambia de sitio.
- Otra pestaña no ve los cambios de `localStorage` hasta recargar (no hay evento `storage`).
- Los enlaces visitados no se guardan entre sesiones.
- Accesibilidad con lector de pantalla (UIA) e información emergente.
- Arrastrar pestañas entre ventanas; carpetas y edición de marcadores.
- `blob:` y esquemas externos como `mailto:`.
- Imprimir, guardar página, ver código fuente y herramientas de desarrollo.
- Volver a una página enviada por POST la pide por GET.
- Una tarea de script larga (compilar y ejecutar un script grande) no se interrumpe: la entrada espera a que acabe.
- `localStorage` y los permisos se borran enteros, sin intervalo de tiempo. IndexedDB se borra por el último cambio de cada
  origen (entero el origen si cambió dentro del intervalo).
- Las descargas interrumpidas solo se reanudan en la misma sesión: al salir se borran sus temporales.
- La interfaz solo está en español (el idioma de las peticiones sale de Windows).

### Gestor de contraseñas y autorrelleno

Las contraseñas viven solo en el proceso navegador; en disco van en `contrasenas.bin` del perfil, cifradas con DPAPI (la
clave del usuario de Windows), igual que las direcciones (`direcciones.bin`). El renderer no puede pedirlas: solo anuncia el
campo con el foco (y su papel) y lo que se envía en un formulario con contraseña. El navegador le pone el origen que él fijó
al confirmar el documento, exige una entrada del usuario en los últimos 5 s para ofrecer nada, y solo admite documentos
`https://` de nivel superior o marcos del mismo origen que la pestaña. Una contraseña sale hacia un renderer únicamente en la
orden de relleno que sigue a un clic en la lista que dibuja el navegador, y se comprueba otra vez que el documento y el
origen (esquema, host y puerto) son los mismos. Un mensaje con otro documento o página, o con valores fuera de límites
(1 KiB por valor), expulsa al renderer; hay pruebas con un renderer hostil en `crates/browser/tests/autofill.rs`.

- Detección en el motor (`rsm-engine::autofill`), como Chrome: `autocomplete` (`username`, `current-password`,
  `new-password`, de direcciones) y, si falta, la posición y el número de campos de contraseña y el nombre, `id`,
  `placeholder` y `aria-label`. Formularios de entrada, registro (contraseña nueva con confirmación) y cambio de contraseña;
  envíos del usuario y de scripts (`submit()`, `requestSubmit()`).
- Burbuja «¿Guardar contraseña?» (Guardar, Nunca, Ahora no) y «¿Actualizar contraseña?» cuando cambia la de un usuario
  guardado o en un formulario de cambio. Sugerencias al enfocar un campo, por origen exacto; nada se rellena al cargar.
- Generador (15 caracteres con CNG, sin caracteres ambiguos) en los campos `new-password`; rellena también la confirmación.
- `rsm://contrasenas/`: lista, búsqueda, mostrar, copiar, editar, borrar, «nunca para este sitio», exportar e importar CSV
  (formato de Chrome; https solamente; celdas con aspecto de fórmula escapadas). Mostrar, copiar, editar y exportar piden
  antes la contraseña de Windows con `CredUIPromptForWindowsCredentialsW` limitado al usuario actual y la comprueban con
  `LogonUserW`; vale 60 s. La exportación advierte de que el archivo no va cifrado. Lo copiado no entra en el historial
  del portapapeles de Windows ni se sincroniza, y se borra a los 30 s si nadie cambió el portapapeles.
- `rsm://ajustes/direcciones`: nombre, empresa, dirección, ciudad, provincia, código postal, país, correo y teléfono;
  apagado por defecto. Nunca tarjetas de pago (`cc-*` y campos que lo parecen se ignoran). Se respeta `autocomplete=off`
  en direcciones.
- Incógnito: no guarda ni pregunta nada, ni anota usos; solo ofrece lo ya guardado si se activa
  «Ofrecer lo guardado en ventanas de incógnito» (apagado por defecto).
- Modo de prueba: admite `http://` de loopback para el formulario local de `examples/formulario_prueba.rs`, nunca
  muestra el diálogo de Windows (`contrasenas reautenticar si|no` hace sus veces) y no toca el portapapeles.

No soportado o pendiente:
- Inicios de sesión sin envío de formulario (por `fetch` o XHR, comunes en aplicaciones de una página): no se detectan.
- Cuentas que solo usan PIN o Windows Hello: `LogonUserW` no puede comprobarlas y no se muestran las contraseñas (Chrome
  usa Windows Hello; aquí haría falta WinRT).
- La lista de sugerencias no se maneja con el teclado ni se filtra con lo escrito; no hay relleno de un clic en el
  icono de la llave ni aviso de contraseñas filtradas, repetidas o débiles.
- Sin campos de usuario y contraseña en pasos separados (primero el usuario, luego la contraseña en otra página).
- Sin edición de direcciones guardadas (solo añadir y borrar) ni varios países con formatos propios.
- Borrar datos de navegación no ofrece borrar contraseñas (se hace en su página).

### Marcos (`<iframe>`)

Funcionan `src`, `srcdoc`, `data:`, `name` y `target`, marcos creados y quitados por script, `loading=lazy`, evento `load`,
navegación dentro del marco, `postMessage` con clonado estructurado y puertos y buffers transferibles (hasta 4 MiB), vídeo y audio
(los autoriza un gesto en el propio marco, suenan como la pestaña y se paran si la página oculta el marco), `sandbox`, `referrerpolicy`, `X-Frame-Options`,
`frame-ancestors` y `frame-src`. Un marco de otro sitio va en otro proceso, distinto también del de las pestañas de ese sitio; los
del mismo sitio de una página comparten uno. Si el proceso de un marco cae o se cuelga, el marco queda vacío y la pestaña sigue.
Límites: 256 marcos por documento y por pestaña, 12 niveles y 24 procesos de marcos por pestaña.

El documento inicial de un marco en blanco (sin `src` o con `about:blank`, sin `srcdoc`) existe en cuanto el elemento entra en el
documento y es del mismo origen: `contentWindow` y `contentDocument` dan su ventana y su documento de verdad, con sus propios
globales (`contentWindow.Array`, `eval`...), y desde dentro `parent`, `top` y `frameElement` dan los de quien lo contiene. Es otro
realm del mismo runtime: se crea la primera vez que se pide (unos 0,9 MB de heap de JavaScript). Al quitar el marco o cargar en
él otra cosa deja de estar en el marco, pero lo que se tomó de él sigue funcionando (hay scripts, como el desafío de Cloudflare,
que sacan así funciones limpias), y se suelta entero cuando nada lo alcanza. Hasta 32 por documento.

`frames[i]`, `frames[nombre]` y `window[nombre]` dan las ventanas de los marcos del documento (el nombre de un marco va antes que
el `id` de un elemento), y en una ventana de otro origen dan sus marcos por posición o nombre: el navegador los resuelve contra
el árbol al usarlos. Un hermano con nombre único es el mismo objeto como `parent.frames[nombre]` y como `e.source`, y
`parent.frames[mi nombre]` es la propia ventana. De una ventana de otro origen solo se leen además `postMessage`, `location`,
`parent`, `top`, `frames`, `closed`, `focus`, `blur`, `close`, `length`, `opener`, `window` y `self`, y solo se escribe
`location`: lo demás lanza `SecurityError`. `scrolling="no"` quita las barras al documento del marco y el desplazamiento con la
rueda (no el de los scripts), igual que `overflow: hidden` en la raíz, que ahora también impide el de la rueda.

Medido en release con 5 cargas alternas: una página sin marcos carga en 26-39 ms (25-36 ms antes; una carga de las cinco tardó
82 ms) y su renderer ocupa lo mismo (10,4-10,6 MB; antes 10,4-10,7 MB). Un marco de otro sitio sencillo añade de 2 a 7 MB de
memoria privada.

No soportado o pendiente:
- Acceso síncrono a marcos del mismo origen que ya cargaron algo (`srcdoc`, `src` del mismo origen): se ven como de otro origen.
- El documento inicial en blanco no se pinta (lo que se ve es un `about:blank` vacío aparte), no tiene layout (la geometría da
  ceros), no descarga nada, no crea workers y `requestAnimationFrame` no avanza en él. Un nodo de una ventana no se puede insertar
  en el documento de otra (lanza `TypeError`).
- `length` de una ventana de otro origen es 0 y sus marcos no se enumeran. El mismo marco visto por posición (`frames[0]`) y
  por nombre, o por su identificador como `e.source` si su nombre se repite, son objetos distintos.
- `window.open` con `opener`, `OffscreenCanvas` transferido a otra ventana.
- Los límites de workers y lienzos son comunes a la página y a sus marcos del mismo proceso; los marcos de otro sitio tienen los suyos.
- Historial: navegar un marco no añade entradas. `<frame>`, `<object>` y `<embed>` con documentos.
- El marco se compone recto y opaco: no se aplican transformaciones, opacidad ni esquinas redondeadas de su elemento. Lo que la
  página pinta encima de un marco se respeta por rectángulos.
- La rueda no pasa a la página al llegar al final de un marco; el tabulador no cruza de un marco a otro; la búsqueda no entra en
  los marcos; sin pantalla completa.
- `allow`, `credentialless`, la directiva `sandbox` de CSP y `frame-src` en un `<meta>`. Los permisos que pide un marco se deniegan, salvo el acceso al almacenamiento.
- Storage Access API: sin `requestStorageAccessFor`, sin `requestStorageAccess({...})` para otros almacenamientos ni la
  cabecera `Sec-Fetch-Storage-Access`; el acceso no pasa a la siguiente carga del marco (se vuelve a pedir, sin
  preguntar). El marco aislado necesita `allow-storage-access-by-user-activation`.
- Descargas iniciadas en un marco. Un marco aislado solo abre pestañas con `allow-popups-to-escape-sandbox`.
- Sin medir con web-platform-tests.

### IndexedDB

`indexedDB.open/deleteDatabase/databases/cmp`, versiones con `upgradeneeded`, `blocked` y `versionchange` entre pestañas,
almacenes con clave en línea o generada, índices (únicos, `multiEntry`, rutas de array), transacciones `readonly`, `readwrite`
y `versionchange` con su ciclo de vida, `commit()` y aborto (con vuelta atrás del esquema), `IDBRequest`, cursores con
`continue`, `continuePrimaryKey`, `advance`, `update` y `delete`, `IDBKeyRange`, `getAll`, `getAllKeys`, `getAllRecords` y las
opciones `IDBGetAllOptions`, `count` y la comparación de claves del estándar. Los valores son el clonado estructurado (con
`Blob`, `File`, `ArrayBuffer`, vistas, `Date`, `Map`, `Set`...). Funciona en ventanas y en workers dedicados.

Los datos están en el proceso navegador, particionados por sitio de nivel superior y origen: un registro de escrituras por
origen, cifrado con DPAPI como el resto del perfil, que se compacta reescribiéndolo entero (temporal, a disco y renombrado) cuando
crece más del doble que los datos. Durabilidad relajada como en Chrome: lo confirmado va a disco en como mucho un segundo. En
incógnito nada toca el disco. Se borra desde «Borrar datos de navegación» (cookies y datos de sitios, por intervalo) y desde el
panel del sitio. Cuotas: 512 MB por origen y 4 GB en total; valores de hasta 128 MB y claves de hasta 1 MB. Todo lo que llega
del renderer se valida como hostil (identificadores, ámbitos, modos, tamaños); un error de forma expulsa al renderer.

Conformidad con web-platform-tests (`IndexedDB`, en el arnés de `rsm-webapi`): 1328/1397 subpruebas (95,1 %). Casi todo lo
que falla depende de lo que el arnés no tiene (marcos de otro origen, `RemoteContextHelper`, workers dentro del arnés,
`SharedArrayBuffer`, `Float16Array`, Storage Buckets) o de clonar `DOMMatrix`, `DOMPoint` e `ImageData`.

Medido en release con 100 000 registros pequeños en una transacción: 1,8 s para encolar los `put` y 2,4 s hasta `complete`;
`getAll` de todos 1,6 s; recorrerlos con un cursor 0,8 s (con lectura anticipada); 1 000 `get` sueltos de uno en uno 0,1 s. Con
esos datos cargados el navegador ocupa 40 MB de memoria privada (17 MB son los datos) y el archivo 18 MB.

No soportado o pendiente:
- Los datos de un origen se cargan enteros en memoria del navegador mientras alguna página los usa (se sueltan al cerrarse).
- No hay punto de control de microtareas tras cada oyente, sino tras cada evento: una promesa resuelta en un oyente se ve
  después de todos los oyentes de ese evento (la transacción sigue activa).
- Un `Proxy` de un array se acepta como clave; `SharedArrayBuffer` y `Float16Array` no existen.
- El documento inicial en blanco de un marco lanza `SecurityError` al usar IndexedDB.
- Sin eventos de cuota del sistema ni `navigator.storage`; sin Storage Buckets.

## layout

Geometría comparada con Chrome 159 (tolerancia de 1 px) en una batería propia: 308 de 315 casos (98 %).
En casos aleatorios: 99,5 % en los pequeños, 97,3 % en los medianos y 92 % en los muy grandes.

No soportado o pendiente:
- Modos de escritura verticales, `::first-line`, `::first-letter` y guionado automático.
- `column-span` y partir flex, grid o tablas entre columnas.
- Anotaciones `ruby`, `text-wrap: balance/pretty`, perspectiva y 3D (se aplanan a 2D).
- Al partir una palabra no se vuelve a dar forma a sus letras (se nota en árabe).
- Más allá de 150 niveles de cajas, el contenido se aplana como hermanos.
- Las cajas salen del árbol aplanado (Shadow DOM), pero los contadores y la numeración de listas siguen el árbol del DOM.
- Consumo alto en páginas de mucho texto: unos 57 MiB para 10 000 párrafos.
- Una caja ajustada al contenido con `overflow: auto` no se ensancha al aparecer la barra de desplazamiento.

## webapi

Conformidad medida con web-platform-tests (`dom`, `html/dom` y `domparsing`): 64 786 de 73 544 subpruebas (88,1 %).
La cifra la domina `html/dom`, casi todo reflexión de atributos (95,6 %); sin ese directorio es el 49,7 %.
El arnés solo termina en 722 de 1 302 archivos, sobre todo por la falta de iframes.

Custom elements y Shadow DOM, medidos con web-platform-tests (`custom-elements`, `shadow-dom` y `dom`), antes y después
de incorporarlos: `custom-elements` del 0,4 % al 70,2 % (3 169 de 4 514 subpruebas), `shadow-dom` del 2,7 % al 34 % (366 de 1 078) y `dom`
del 61,4 % al 62,1 %. Lo que falta en `shadow-dom` es sobre todo foco, `relatedTarget` y propuestas aún en borrador.

Contra la huella digital: `navigator` y `screen` dan valores genéricos y redondeados, `performance.now` tiene
0,1 ms de resolución, `visualViewport` repite `innerWidth`/`innerHeight` con escala 1, `document.fonts` no enumera
fuentes y no existen `deviceMemory`, `connection`, `getBattery` ni `userAgentData`.

Custom elements: definición, mejora (también de los elementos del parser), reacciones con su pila de colas y la cola de
respaldo, elementos personalizados integrados (`is`), `:defined`, `disabledFeatures` y `ElementInternals` con
`shadowRoot` y `states`. Shadow DOM: `attachShadow`, slots con asignación por nombre y manual, `slotchange`,
`composedPath` y redirección de eventos, `getRootNode({composed})`, hojas construidas (`new CSSStyleSheet`,
`replace`) y `adoptedStyleSheets`. Los elementos con `id` (y los `embed`, `form`, `img` y `object` con `name`) son
propiedades de la ventana, por detrás de los globales reales.

Módulos: se descargan en paralelo con CORS, cada uno pasa por la CSP y por `integrity` (atributo o mapa de importación), y
los que fallan por la red se pueden reintentar. Límites por página: 10 000 módulos, 1 000 niveles, 32 MiB por módulo y
128 MiB en total. No admiten CSS (`type: "css"`) y la CSP no se vuelve a comprobar tras una redirección.

Workers dedicados (`new Worker(url, {type, name, credentials})`, clásicos y de módulo, desde URL del mismo origen,
`blob:` y `data:`): cada uno con su `Runtime`, su hilo (4 MiB de pila, comprobado en el sandbox real), su bucle de eventos,
32 MiB de heap y 60 s por tarea. Dentro hay `self`, `WorkerGlobalScope`, `WorkerNavigator` (los mismos valores genéricos
que la ventana), `WorkerLocation`, `importScripts`, `fetch`, XHR, temporizadores, `crypto`, `performance`, `Blob`, `URL`,
`TextEncoder`... (las mismas clases de la ventana, sin las del documento). Toda su red pasa por el `Host` de la página.
Mensajes con clonado estructurado entre hilos y transferencia de `ArrayBuffer` (sin copia) y `MessagePort` (también entre
dos workers); errores sin capturar llegan al `Worker` como `ErrorEvent`; `terminate()` corta también un bucle infinito o
una espera de red (y aborta sus peticiones); CSP `worker-src` (con `child-src`, `script-src` y `default-src` de respaldo).
Límites por página: 16 workers vivos y 512 MiB de heap entre todos (los que pasan del límite reciben `error`); colas de
mensajes de 64 MiB o 65 536 mensajes por sentido (el worker espera; la página descarta con aviso). Medido: 8 workers
arrancan y responden en 13 ms; cada uno parte de unos 2 MiB de heap. Un `Worker` que nadie escucha ni alcanza se termina
al recogerlo el GC; los mensajes que esperaban en un puerto viajan con él al transferirlo. web-platform-tests de `workers`
(a través del motor, sin los manejadores en Python del servidor de WPT): 519 de 963 subpruebas (53,9 %); lo que falta es
sobre todo `SharedWorker`, workers anidados y pruebas que necesitan esos manejadores.

WebSocket (`WebSocket`, `CloseEvent`; ventana y workers): estados, `open`/`message`/`error`/`close`, `binaryType`
(`blob` y `arraybuffer`), `bufferedAmount` (baja cuando el navegador confirma que salieron los bytes), `protocol`,
`extensions`, `close(code, reason)` con sus excepciones y CSP `connect-src` (con `default-src`; `ws:` se compara como `http:`
y `wss:` como `https:`). La conexión la abre solo el navegador (`host/sockets.rs`): el renderer pide abrir, enviar, cerrar
y cortar por IPC, y el navegador valida origen, sitio de nivel superior, contenido mixto (`ws:` desde `https:` lanza
`SecurityError`), red local, cookies y límites: 128 conexiones por página, 64 por origen, ritmo de envío, colas acotadas en
bytes y mensajes de hasta 4 MiB por la IPC (uno mayor hace fallar la conexión); al navegar o cerrar una pestaña se cortan
sus conexiones. Desde un worker, todo pasa por la página. `EventSource` (ventana y workers, en `eventsource.js` sobre el
`fetch` con cuerpo en streaming): análisis del flujo (BOM, CR/LF/CRLF partidos entre trozos, comentarios, `event`, `data`,
`id`, `retry`), eventos de confianza con nombre y `MessageEvent` (`origin`, `lastEventId`), `withCredentials`, `close`,
reconexión tras `retry` (3 s por omisión) con `Last-Event-ID` y fallo definitivo si la respuesta no es 200 con
`text/event-stream`. Tope de 16 MiB por línea o evento. web-platform-tests de `eventsource` contra un servidor propio en
Python que imita los manejadores de wptserve: ver el informe de la entrega; las de `websockets` necesitan manejadores
`.py_wsh` de pywebsocket y no se pudieron ejecutar.

Canvas 2D (`getContext('2d')`, `OffscreenCanvas` también en workers, `transferControlToOffscreen`): estado completo,
transformaciones, trazados y `Path2D` (con datos SVG), relleno y trazo con guiones, uniones y extremos, gradientes
lineales, radiales y cónicos, patrones, texto (`fillText`, `strokeText`, `measureText` completo, con las mismas fuentes y
la misma selección que el layout), `drawImage` desde `img`, `video`, `canvas`, `OffscreenCanvas` e `ImageBitmap`,
`getImageData`/`putImageData`, sombras, las 26 operaciones de composición y mezcla, `filter` (blur, color y
`drop-shadow`), `clip`, `isPointInPath`/`isPointInStroke`, `toDataURL`, `toBlob`, `convertToBlob`, `ImageData`,
`createImageBitmap` (también desde `Blob`). Rasteriza `rsm-gfx` sin `unsafe`: cada orden en una capa de su tamaño que se
compone sobre el lienzo; la página pinta la instantánea del lienzo sin copiarla, y redibujarlo solo daña su caja.
- Contaminación: una imagen de otro origen sin CORS (o un lienzo o patrón contaminados) impide leer los píxeles
  (`SecurityError`).
- Huella digital: lo que leen los scripts (`getImageData`, `toDataURL`, `toBlob`, `convertToBlob`) lleva una
  perturbación mínima y estable por sitio y sesión: en uno de cada 32 píxeles visibles, elegido con una clave SipHash
  aleatoria del proceso (uno por sitio) mezclada con el sitio, la posición y el color, cambia el bit menos significativo de
  un canal. El mismo dibujo da lo mismo en el mismo sitio y sesión; ningún color cambia en más de 1. `measureText` usa
  las fuentes que ya expone el layout, así que no revela más.
- Límites: 384 MiB de píxeles de lienzos por página (incluidos sus workers), lados de hasta 32 767, 4 096 niveles de
  `save()`, 4 Mi puntos por trazado; lo que no cabe se queda sin píxeles (`toDataURL` da `data:,`).
- Comparado con Chrome 159 en 12 escenas propias de 300×200: diferencia media por canal de 0 a 2,4 (el texto, por el
  hinting) y como mucho un 2,6 % de píxeles con más de 32 de diferencia. web-platform-tests de `html/canvas/element`:
  1 813 de 3 851 subpruebas (47,1 %); las secciones de la API básica están entre el 82 y el 100 % (estado,
  transformaciones, composición, sombras, trazados, estilos, imágenes, píxeles); lo que baja la cifra son propuestas
  (`drawElementImage`, capas, HDR, gama amplia), el texto con fuentes web y `ImageBitmap` desde vídeo o con EXIF.
- Extremo a extremo: una demo de Chart.js 4 (barras, rosco y líneas con relleno) se ve como en Chrome. En
  stackoverflow.com la verificación de Cloudflare ya no falla con `undefined is not a constructor`: ahora pide
  `contentWindow.eval` de un iframe (`Cannot read properties of null (reading "eval")`), que necesita iframes con documento.

Flujos: `ReadableStream` (sin flujos de bytes ni lectores BYOB), `WritableStream`, `TransformStream`,
`TextDecoderStream`, `TextEncoderStream`, `pipeTo` (con `signal` y `prevent*`), `pipeThrough` y `tee`. La
contrapresión es mínima: cada escritura espera a la anterior, `ready` no espera y no se usan las estrategias de cola.

No soportado (las API ausentes faltan de verdad, no son simulacros):
- Workers: anidados (`Worker` no existe dentro de un worker), `requestAnimationFrame` en workers y CSP propia del
  worker (hereda la de la página).
- Canvas: `bitmaprenderer` y WebGPU (`getContext` devuelve null; WebGL, ver la sección webgl), `captureStream`, regiones de pulsación,
  `drawFocusIfNeeded` y `scrollPathIntoView` (no hacen nada), fuentes web en el texto del lienzo (solo las del sistema),
  `getTransform` devuelve un objeto con `a`..`f` (no hay `DOMMatrix`), `currentcolor` es negro, `alpha: false` solo
  pinta el fondo negro inicial, gama amplia y HDR, y no hay codificador JPEG ni WebP (se entrega PNG, como permite el
  estándar). Con `crossorigin` se da la imagen por limpia si cargó (el motor la pide con CORS).
- Custom elements: el parser no construye los elementos al crearlos, sino al empezar la siguiente tarea (sus hijos ya
  están analizados cuando corre el constructor); sin registros con ámbito, elementos asociados a formularios
  (`setFormValue`, validación), reflejo ARIA de `ElementInternals` ni `:state()`.
- Shadow DOM: `delegatesFocus` y la navegación con tabulador no entran en las sombras; `elementFromPoint` y
  `relatedTarget` no se redirigen; las `<link rel=stylesheet>` de un árbol de sombra no se cargan; no se clonan ni
  serializan raíces de sombra (`clonable`, `getHTML`). Con varios elementos del mismo nombre, la ventana da el primero.
- `PerformanceObserver` solo conoce `mark`, `measure` y `navigation` (sin `paint` ni `resource`), y los tiempos de la
  navegación son los del cambio de `readyState`. `document.fonts.check` responde según haya terminado la carga y
  `load` no devuelve fuentes; no existe `FontFace`.
- Web Animations: `Element.animate()`, `Animation` (reproducir, pausar, cancelar, terminar, invertir, velocidad, tiempos,
  `finished`, eventos y retirada de las tapadas), `KeyframeEffect`, `document.timeline` y `getAnimations()`. Falta la
  composición `add`/`accumulate`, `iterationStart` al pintar, otras líneas de tiempo y que `getAnimations()` incluya las de
  CSS. El reloj lo lleva la página: `finish` llega con un temporizador y no con el fotograma.
- API de pantalla completa y popover.
- `WebSocket`: sin WebSocket sobre HTTP/2 (RFC 8441), `WebSocketStream` ni `permessage-deflate` con contexto compartido; un
  mensaje de más de 4 MiB, enviado o recibido, hace fallar la conexión (límite de la IPC) y la CSP `connect-src` solo
  se aplica a `WebSocket` (ni `fetch`, ni XHR, ni `EventSource` la comprueban en el renderer). `EventSource`: sin
  reintento tras un 5xx (como la especificación: cualquier respuesta que no sea 200 `text/event-stream` cierra),
  `window.stop()` no lo cierra y sus eventos no se crean en el reino de la ventana que lo contiene si es de un marco.
- `SharedWorker`, service workers y la Cache API (`caches`, `Cache`: faltan de verdad). IndexedDB tiene su propia sección.
- WebGL 2, WebRTC, notificaciones, geolocalización y portapapeles asíncrono.
- Documento y globales de otras ventanas (ver Marcos, en rsmium); XHR síncrono; `document.write` fuera del análisis.
- `CSS.supports` solo entiende declaraciones con `not`, `and` y `or` (no `selector()`).
- La CSP no restringe `eval`. `innerText` es una aproximación sin layout.
- Límites: 2 millones de nodos por ventana y 4 096 niveles de profundidad al insertar desde scripts.

## webgl
Ver [estado/webgl.md](estado/webgl.md).

## engine

Comparado a la vista con Chrome 159 sin JavaScript: example.org, Hacker News, DuckDuckGo lite, rust-lang.org,
Wikipedia y un blog sencillo se ven prácticamente iguales; MDN pierde varios iconos.

SVG en la página: `<use>` toma símbolos del propio documento y de archivos de sprites del mismo origen (como mucho 16
por página, con las reglas de su `<style>`); a lo que muestra un `<use>` sin tener caja (`<symbol>`, `<defs>`, un
`<svg>` oculto) se le aplican las hojas, como a la copia en los demás navegadores (hasta 4 096 elementos). Los colores
con `light-dark()` siguen el `color-scheme` del elemento.

Con scripts (clásicos y módulos, en el orden del estándar: bloqueantes, `defer`, `async`, `document.write`), medido en release en
diez sitios reales: primer pintado entre 85 y 285 ms desde la cabecera (GitHub, 0,8 s, porque antes
compila 68 módulos; The Guardian, 2,5 s), `load` entre 175 ms y 1,1 s (The Guardian, 4,3 s), 18 a 126 MB de memoria privada por página y de 2,5 a 16 ms por fotograma al desplazar. Funcionan el buscador
con sugerencias y los menús de Wikipedia, Hacker News, rust-lang.org y el aviso de cookies de El País. The Guardian monta ya sus
componentes con módulos. GitHub muestra la lista de archivos y el README, y DuckDuckGo sus resultados (los dos exigen
`Intl`). Stack Overflow no pasa de la verificación de Cloudflare, que usa los globales
de un marco en blanco (`contentWindow.eval`).

El documento es siempre del motor; la ventana de scripts lo recibe prestado, junto con la vista, mientras corre su
código, y las consultas de geometría y estilo que hace un script ven sus propios cambios.

No soportado o pendiente:
- Shadow DOM: estilo, layout, pintura y punteria usan el árbol aplanado; las `<link>` de hojas dentro de una sombra
  no se cargan.
- Con scripts: los scripts no esperan a las hojas de estilo pendientes; los módulos que llegan juntos se compilan antes de pintar; las hojas que añade un script van al final de la
  cascada; `scroll` solo se avisa para el documento; los eventos de transición no llevan `propertyName`; la selección
  hecha por scripts no se pinta; `IntersectionObserver` no descuenta recortes de ancestros; los valores usados de
  `getComputedStyle` solo cubren `width` y `height`; el aviso de validación nativo no sale si el envío lo inicia un clic.
- `Content-Security-Policy` solo restringe scripts (cabecera y `<meta>`), no imágenes ni estilos.
- Al abrir un menú desplegable hecho con scripts puede quedar una franja sin repintar junto a él.
- `<object>`, `<embed>`, `<meta name=viewport>` y hojas alternativas.
- Desplazamiento: lo anima y lo pinta un hilo compositor del renderer con una lista grabada de varias pantallas (con
  presupuesto en bytes), al ritmo del refresco del monitor y sin esperar a scripts ni a layout. Solo el del documento:
  las cajas con barra propia y las páginas con fondos fijos o `sticky` dentro de transformaciones los mueve la página.
  Medido en es.wikipedia.org/wiki/España a 1400×900: 1,2-1,5 ms de mediana por fotograma y 16,7 ms entre fotogramas
  (máximo 17-33 ms).
- Memoria privada del renderer 9 s después de cargar (mediana de 3): elpais.com 114 MB, github.com/rust-lang/rust
  103 MB, duckduckgo.com 83 MB y es.wikipedia.org/wiki/España 88 MB (antes 139, 137, 112 y 103). Con la página
  quieta se recoge la basura de los scripts y se compactan sus tablas (unos 14 ms, como mucho cada 30 s), y el
  ejecutable usa el montón por segmentos de Windows (`crates/browser/rsmium.manifest`).
- Mientras llega el documento, estilos y layout no se recalculan con cada trozo de red sino dejando entre pasadas el
  doble de lo que costó la última, y el renderer no atiende mensajes más de 12 ms seguidos sin pasar por la pantalla:
  en la portada de theguardian.com el primer pintado baja de 4,4-6,9 s a 0,5-0,7 s (mediana de 5 cargas: 0,56 s) y la carga
  completa de 6-11 s a 1,7-3,2 s (mediana 1,9 s).
- Primer pintado: espera a que el parser salga del `<head>` y a sus hojas, con un tope de 5 s; mientras, no hay
  "actualizar el renderizado" (ni `requestAnimationFrame` ni observadores) y se sigue viendo lo anterior. Antes, un
  documento nuevo sin datos aún (red lenta o renderer ocupado) pintaba un fotograma vacío que contaba como primer
  pintado, y lo que llegaba después se veía sin estilos hasta que llegaban sus hojas.
- Análisis especulativo: mientras el parser espera a un script, se miran por delante los bytes ya recibidos y se piden
  hojas, scripts clásicos e imágenes (no `srcset`, `<picture>`, `loading=lazy` ni módulos); el elemento usa luego esa
  respuesta. Como mucho 64 peticiones y 32 MiB; lo que nadie reclama se cancela al acabar el análisis.
- Medido en release (mediana de 3, ms desde la cabecera del documento, caché fría; primer pintado / carga completa):
  es.wikipedia.org/wiki/España 284 / 1559 (Chrome 159 sin ventana: 318 / 351), github.com/rust-lang/rust 647 / 1022
  (605 / 392), www.apple.com/es/ 172 / 656 (219 / 537), duckduckgo.com/?q=rust 183 / 1586 (479 / 646). En Chrome la
  segunda cifra es `load`; aquí, además, que no quede trabajo en otros hilos.
- Imágenes de `<img>` fuera del documento: cargan, avisan con `load` o `error` y se liberan con la recolección de
  basura cuando nadie las referencia. La caché de imágenes es por página, no HTTP: una ya cargada no se vuelve a pedir.
- Filtros SVG, `border-image`, `background-blend-mode`; máscaras por luminancia. `backdrop-filter` no se aplica
  dentro de un grupo con opacidad, mezcla o filtro propios, ni a más de dos niveles.
- `scroll-padding` y `scroll-margin` se aplican al saltar a un fragmento y en `scrollIntoView()`; `scroll-snap-*` no.
- SVG: filtros, máscaras, patrones, marcadores, `<image>`, `foreignObject`, `textPath` y animaciones.
- Formularios: `pattern`, selectores de archivo, fecha y color, `datalist`; texto de los campos sin bidi.
- Arrastrar y soltar, `contenteditable`, `accesskey` y desplazamiento automático al seleccionar.
- `:visited` marca los enlaces seguidos en el propio documento y los que indique el anfitrión.
- La página no pide `/favicon.ico` si no lo declara.
