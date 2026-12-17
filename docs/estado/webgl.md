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
- Medidas: 98,1 % de los casos de sombreadores extraíbles de la suite de Khronos (los demás dependen de JavaScript de la
  propia prueba) y todo programa enlazado compila en HLSL; escenas propias contra Chrome sin cabeza: 7 de 7 iguales salvo
  5 píxeles de borde como mucho; suite de Khronos de WebGL 1 por la API (WARP): 95,1 % de las comprobaciones y 546 de
  734 archivos sin fallos (`crates/webapi/tests/webgl_cts.rs`, lee la suite de `WEBGL_CTS_DIR`; muchos de los que no
  terminan necesitan un lienzo 2D que el arnés no tiene); una escena de three.js en el navegador entero, contra Chrome:
  las 64 medias de color a 1 nivel como mucho.

No soportado: WebGL 2 y GLSL ES 3.00 (el analizador acepta buena parte de 3.00, pero no hay API ni traducción completa),
`OffscreenCanvas` con WebGL, texturas comprimidas, multimuestreo (`antialias` se informa falso), `gl_PointSize` (los
puntos miden un píxel y `gl_PointCoord` vale 0,5), muestrear texturas de profundidad, `copyTexImage2D` a formatos de
luminancia o alfa (copia RGBA tal cual), conversión de espacio de color al subir imágenes, y los objetos de GL viven
hasta su `delete*` o hasta que desaparece el contexto (no los libera el recolector). El lienzo WebGL se compone leyendo
sus píxeles en cada fotograma (falta la capa de composición en el proceso de GPU).
