# Arquitectura

## Procesos
- **Navegador** (privilegiado): ventana, pestanas, omnibox, perfil, red y politica de privacidad.
- **Renderer** (uno por sitio, en sandbox): HTML, CSS, JS, layout y pintura. Sin red ni disco:
  todo lo pide por IPC y el navegador valida cada mensaje como hostil.
- **Medios** (uno por renderer y perfil de aislamiento, solo mientras hay `<audio>` o `<video>`):
  ejecuta los decodificadores de Media Foundation. Recibe bytes y devuelve fotogramas y muestras.

Las paginas se pintan en memoria compartida que el navegador compone. Un renderer caido deja
la pestana en error sin afectar al resto.

## Medios
```
red (navegador) --bytes--> proceso de medios --NV12 en memoria compartida--> renderer --> compositor
                                  |--muestras f32 en un anillo--> navegador --> WASAPI
navegador: reloj maestro (bloque de control que leen los otros dos)
```
- Los codecs son los de Windows. No estan en el renderer porque `MFStartup` falla sin leer el
  registro de la maquina, y el sandbox del renderer no se relaja por nada.
- Perfil **estricto** (MP4, MP3, AAC, WAV, FLAC): el sandbox del renderer mas la capacidad
  `registryRead`. Perfil de **extensiones** (WebM): ademas sin LPAC ni listas restrictivas en el
  token, porque Windows solo encuentra VP8/VP9, que vienen en un paquete, con la identidad del
  usuario. Cada perfil es un proceso distinto; el de extensiones solo se lanza para WebM y solo si el
  usuario lo permite en la configuración (apagado por defecto), y eso lo comprueba el navegador al lanzar.
- El proceso de medios no ve URL, cookies ni cabeceras, y lo que dice se valida como hostil. El
  renderer recibe los fotogramas en secciones de solo lectura. Si muere, sus elementos reciben
  `error` y nada mas.
- La descarga va por el intermediario de red con peticiones de rango y solo avanza hasta donde el
  proceso de medios pide; este guarda como mucho 16 MiB por reproductor.
- El dispositivo de audio lo abre el navegador, que solo recibe muestras ya decodificadas. Si nada
  va a sonar no se abre: un sumidero nulo lleva el ritmo.
- La maquina de estados de `HTMLMediaElement` (`rsm-media::element`) es pura: ni DOM ni procesos.
- Media Source Extensions: el renderer demultiplexa el MP4 fragmentado que anade la pagina (`rsm-media::fmp4`), decide que
  muestras quedan y calcula `buffered`; las muestras van, por el navegador, al proceso de medios, que las guarda y las
  decodifica como las de un archivo. No hay red: la URL `blob:` solo enlaza el elemento con su `MediaSource`.

## Crates (cada uno solo depende de los anteriores que se indican)
| Crate | Depende de | Funcion |
|---|---|---|
| sys | - | Win32: ventanas, TLS (Schannel), CNG, IPC, sandbox, Media Foundation, WASAPI |
| codec | - | inflate, gzip, zlib, brotli, checksums, base64 |
| url | - | URL Standard, origenes, sitio registrable |
| net | sys, codec, url | HTTP/1.1 y HTTP/2, cookies, cache, HSTS |
| dom | - | arbol en arena |
| html | dom | tokenizador y construccion del arbol |
| css | dom | parser, selectores, cascada, valores computados |
| js | - | parser, bytecode, VM y GC, sin conocer el DOM |
| image | codec | PNG, JPEG, GIF, WebP, BMP, ICO |
| text | codec | TrueType/CFF, shaping, rasterizado de glifos |
| gfx | text | display list y rasterizador |
| media | - | estado de `HTMLMediaElement`, formatos, MP4 fragmentado, YUV a BGRA, composicion, memoria compartida |
| layout | dom, css, text | arbol de cajas y fragmentos |
| webapi | url, dom, html, css, js, media | bindings JS-DOM; geometria, red y almacenamiento los da el integrador |
| engine | los del renderer | ciclo de vida de la pagina, estilo, layout y pintura |
| protocol | - | mensajes navegador-renderer, con decodificacion que valida todo |
| rsmium | todos | aplicacion, interfaz y orquestacion de procesos |

## Flujo
bytes -> html -> DOM -> css -> layout -> display list (gfx) -> pixeles -> memoria compartida -> ventana
