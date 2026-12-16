# Arquitectura

## Procesos
- **Navegador** (privilegiado): ventana, pestanas, omnibox, perfil, red y politica de privacidad.
- **Renderer** (uno por sitio, en sandbox): HTML, CSS, JS, layout y pintura. Sin red ni disco:
  todo lo pide por IPC y el navegador valida cada mensaje como hostil.

Las paginas se pintan en memoria compartida que el navegador compone. Un renderer caido deja
la pestana en error sin afectar al resto.

## Marcos
El árbol de marcos de cada pestaña solo existe en el navegador (`host/frames.rs`). El documento de un marco es una página más del
renderer de su sitio; la clave de proceso es sitio, perfil y, si el marco es de otro sitio, sitio de nivel superior. Los documentos
sin red (`srcdoc`, `data:`) van con quien los escribió. Cada documento tiene su propio runtime de JavaScript.

El navegador fija el origen de cada documento, su sitio de nivel superior y su aislamiento, y aplica la política de incrustación
(`host/embed.rs`) antes de entregar nada. Un renderer nombra a otra ventana con una referencia relativa que el navegador
resuelve; el origen de un mensaje lo pone él. Hablar en nombre de una página ajena expulsa al renderer.

Cada marco pinta en su superficie. El renderer que lo contiene dice dónde va, cómo se recorta y qué lo tapa; el navegador compone
y reparte el ratón con esos mismos datos, de modo que recibe el clic lo que el usuario ve.

## Crates (cada uno solo depende de los anteriores que se indican)
| Crate | Depende de | Funcion |
|---|---|---|
| sys | - | Win32: ventanas, TLS (Schannel), CNG, IPC, sandbox |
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
| layout | dom, css, text | arbol de cajas y fragmentos |
| webapi | url, dom, html, css, js | bindings JS-DOM; geometria, red y almacenamiento los da el integrador |
| engine | los del renderer | ciclo de vida de la pagina, estilo, layout y pintura |
| protocol | - | mensajes navegador-renderer, con decodificacion que valida todo |
| rsmium | todos | aplicacion, interfaz y orquestacion de procesos |

## Flujo
bytes -> html -> DOM -> css -> layout -> display list (gfx) -> pixeles -> memoria compartida -> ventana
