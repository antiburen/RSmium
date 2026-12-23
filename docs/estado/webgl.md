# WebGL
WebGL 1 completo en API (`WebGLRenderingContext`, objetos, `getParameter`, errores de GL, pérdida y restauración del
contexto) con `ANGLE_instanced_arrays`, `OES_vertex_array_object`, `OES_standard_derivatives`, `OES_element_index_uint`,
`OES_texture_float`/`_half_float` (+`_linear`), `WEBGL_depth_texture`, `EXT_texture_filter_anisotropic`, `EXT_blend_minmax`,
`EXT_shader_texture_lod`, `EXT_frag_depth`, `WEBGL_draw_buffers`, `WEBGL_color_buffer_float`, `EXT_color_buffer_half_float` y
`WEBGL_lose_context`. El renderer valida cada llamada con el estado de GL de `rsm-webgl` y solo envía las válidas; el
proceso de GPU las decodifica y vuelve a aplicar con el mismo estado (cualquier discrepancia pierde el contexto) y las
ejecuta en Direct3D 11 (`rsm-webgl-gpu`). Los sombreadores se analizan y validan con un compilador propio (reglas del
Apéndice A, identificadores reservados, longitud de tokens, anidamiento, recursión) y se traducen a HLSL de modelo 5.

- Privacidad: `getParameter` da valores fijos de Chrome en Windows (no los de la GPU), no existe
  `WEBGL_debug_renderer_info` ni extensiones de tiempo, y `readPixels` lleva la perturbación de `getImageData`.
- Conectado al proceso de GPU (ver `docs/GPU.md`, 5.4). Sin proceso de GPU (o sin el ajuste de aceleración), las
  interfaces de WebGL no existen y `getContext` da null; si el proceso de GPU cae, los contextos se pierden
  (`webglcontextlost`) y la página no se cuelga.
- Mientras el proceso de GPU arranca, el final de una tarea no presenta los lienzos (salen cuando llega) y la página
  sigue; solo espera quien pide un dato (`readPixels`, `getError`), sin aviso de «la página no responde» (el hilo lector
  contesta los `Ping`, como mucho 60 s por arranque). El navegador recuerda qué decodificaba el proceso de GPU y lo
  anuncia desde el principio en la sesión siguiente (`gpu-formats` en el perfil).
- Medidas: 98,1 % de los casos de sombreadores extraíbles de la suite de Khronos (los demás dependen de JavaScript de la
  propia prueba) y todo programa enlazado compila en HLSL; escenas propias contra Chrome sin cabeza: 7 de 7 iguales salvo
  5 píxeles de borde como mucho; suite de Khronos de WebGL 1 por la API (WARP): 95,1 % de las comprobaciones y 546 de
  734 archivos sin fallos (`crates/webapi/tests/webgl_cts.rs`, lee la suite de `WEBGL_CTS_DIR`; muchos de los que no
  terminan necesitan un lienzo 2D que el arnés no tiene); una escena de three.js en el navegador entero, contra Chrome:
  las 64 medias de color a 1 nivel como mucho.

WebGL 2 (`WebGL2RenderingContext`, `crates/webapi/src/webgl/v2.rs`): toda la API de `WebGL2RenderingContextBase`
sobre el mismo estado compartido (`rsm-webgl`: `gl/state2.rs`, `gl/cmd2.rs`, `gl/formats2.rs`) y el ejecutor de
Direct3D (`rsm-webgl-gpu`, `exec/v2.rs`): GLSL ES 3.00 a HLSL, formatos internos con tamaño (enteros incluidos),
texturas 3D y matrices, `texStorage*`, desempaquetado con `UNPACK_ROW_LENGTH`/`IMAGE_HEIGHT`/`SKIP_*`, muestreadores
y de comparación, bloques de uniformes, `copyBufferSubData` y `getBufferSubData`, atributos enteros, instancias,
`drawBuffers`, `clearBuffer*`, `blitFramebuffer`, multimuestreo en renderbuffers, framebuffers de lectura y dibujo,
`readPixels` de formatos enteros y reales con `PACK_*`, consultas y sincronización. **Activo por defecto**; con
`--sin-webgl2`, `getContext('webgl2')` da null y no existen sus interfaces. three.js (r149) usa WebGL 2 y su escena
contra Chrome queda con las 64 medias a 1 nivel. Suites de Khronos por el motor (`crates/engine/tests/webgl_cts.rs`: lienzo 2D, imágenes, vídeo e `ImageBitmap` de
verdad, ejecutor WARP): WebGL 1, 98,5 % de 73 961 comprobaciones y 635 de 734 archivos sin fallos; WebGL 2, 97,9 % de
275 040 comprobaciones y 896 de 1 175 archivos sin fallos (`transform_feedback` al 100 %). three.js contra Chrome, en
WebGL 1 y 2: ninguna de las 64 celdas difiere en más de 6 (máxima 1). Por el arnés de `rsm-webapi` (sin lienzo 2D ni imágenes,
así que no ejecuta esas pruebas) daban 98,9 % y 74,8 %. Lo que más resta ahora en WebGL 2: subidas desde `ImageBitmap`
y vídeo (unas 500 pruebas de `textures`), WebGL en `OffscreenCanvas` (las 68 de `webgl_canvas` se cortaban al crearlo; ya existe). Mínimos de las dos en
`pruebas/minimos.txt` (`cargo x suites`, carpeta en `WEBGL_CTS_DIR`).

Fuentes de imagen: los `ImageBitmap` llevan su propia orientación y premultiplicación (los ajustes de
desempaquetado no se les aplican) y, con `premultiplyAlpha: "none"`, sus píxeles sin premultiplicar; `UNPACK_FLIP_Y`
voltea la imagen entera antes de tomar el rectángulo de `UNPACK_SKIP_*`, y las imágenes del DOM valen para
`texImage3D`. WebGL en `OffscreenCanvas`, en el hilo principal y en los workers (como fuente de imágenes, con
`transferToImageBitmap` y, si viene de `transferControlToOffscreen`, dibujando su `<canvas>` al acabar cada tarea;
con sus eventos de pérdida y recuperación en el propio `OffscreenCanvas`). Vídeo como fuente (`crates/browser/tests/webgl.rs`, con un vídeo H.264 real): si lo decodifica la GPU,
`texImage2D(video)` copia el fotograma de GPU a GPU dentro del proceso de GPU (NV12 a RGBA con el sombreador de la
composición, en el nivel de la textura) y los lectores en CPU (`drawImage(video)`, `createImageBitmap`, captura) reciben
una lectura acotada del fotograma (BGRA, como mucho 1280x720) leída en el proceso de GPU; si no, salen de los
fotogramas del proceso de medios. El renderer nombra solo sus reproductores (`Request::VideoTexture`/`VideoPixels`);
el navegador los resuelve a flujo y fotograma solo dentro de la página (`MediaHub::gpu_frame`), y las variantes
resueltas que mande un renderer lo expulsan. Incógnito no decodifica en la GPU: lee por el proceso de medios.
Reglas de origen (vídeo o imagen de otro origen sin CORS: `SecurityError` en WebGL, lienzo 2D contaminado): las decide
la descarga, no el atributo `crossorigin` al dibujar. Las imágenes guardan si su respuesta fue opaca; de los vídeos, el
navegador dice a la página si la primera respuesta quedó opaca (`MediaEvent::Origin`: algún salto a otro origen sin
CORS, comparando con el origen real del documento, opaco en marcos con `sandbox`) y corta la descarga si un rango
posterior cambia; hasta saberlo, el vídeo cuenta como de otro origen.

Retroalimentación de transformaciones (WebGL 2): objetos con sus enlaces indexados en la máquina de estados
compartida, `transformFeedbackVaryings` resuelto al enlazar (variables de salida, elementos `v[i]`, `gl_Position` y
`gl_PointSize`; entrelazada hasta 64 componentes o separada hasta 4 buffers de 4), las reglas de WebGL 2 sobre
buffers enlazados a la vez a la captura y a otro destino, sitio en los buffers comprobado antes de dibujar y la
consulta `TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN`. En el proceso de GPU, salida de flujo de Direct3D 11 (sombreador
de geometría nulo creado con el código del de vértices; con `RASTERIZER_DISCARD` sin rasterizar): lo capturado se
lee y vuelve a la copia del buffer. Las salidas que no usa el sombreador de fragmentos van en filas extra.

Sin soporte en WebGL 2: texturas comprimidas, subir datos a texturas de profundidad e
imágenes del DOM a texturas 3D, `blitFramebuffer` de profundidad y plantilla y con filtro lineal al escalar; las
consultas de oclusión dicen si hubo algún dibujo (no cuentan muestras).

No soportado:
texturas comprimidas, multimuestreo del lienzo por defecto (`antialias` se informa falso), `gl_PointSize` (los
puntos miden un píxel y `gl_PointCoord` vale 0,5), muestrear texturas de profundidad en WebGL 1, `copyTexImage2D` a formatos de
luminancia o alfa (copia RGBA tal cual), conversión de espacio de color al subir imágenes, y los objetos de GL viven
hasta su `delete*` o hasta que desaparece el contexto (no los libera el recolector). El lienzo WebGL se compone leyendo
sus píxeles en cada fotograma (falta la capa de composición en el proceso de GPU).

Idea apuntada, sin hacer: un tope a la espera mientras arranca el proceso de GPU (`getContext` daría un contexto
perdido y, al estar lista, `webglcontextrestored`). Chrome mata una GPU colgada a los 30 s. No se hace porque la causa
de las esperas de minutos está quitada (`docs/GPU.md`, 4.5): en 20 ternas con la máquina cargada, crear el dispositivo
tardó 5,2 s de mediana, 14 s en el percentil 90 y 18 s como mucho (sin el arreglo, 14, 291 y 407 s). Sigue siendo una
espera sin plazo: si vuelve a verse una de más de 30 s, retomarla.
