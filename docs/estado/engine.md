# engine

**Resumen:** Motor de páginas: carga progresiva, pintado, imágenes, fuentes web, SVG básico, interacción, formularios, animaciones CSS y scripts clásicos y de módulo.

Comparado a la vista con Chrome 159 sin JavaScript: example.org, Hacker News, DuckDuckGo lite, rust-lang.org,
Wikipedia y un blog sencillo se ven prácticamente iguales; MDN pierde varios iconos.

SVG en la página: `<use>` toma símbolos del propio documento y de archivos de sprites del mismo origen (como mucho 16
por página, con las reglas de su `<style>`); a lo que muestra un `<use>` sin tener caja (`<symbol>`, `<defs>`, un
`<svg>` oculto) se le aplican las hojas, como a la copia en los demás navegadores (hasta 4 096 elementos). Un
`<image>` se carga como un `<img>` y sigue `preserveAspectRatio`; dentro de un archivo SVG solo valen las URL `data:`.
Los elementos de un `<svg>` dan su caja a `getBoundingClientRect` y a `IntersectionObserver`. Los colores
con `light-dark()` siguen el `color-scheme` del elemento. El ratón, `:hover`, el cursor y `elementFromPoint` llegan a
las formas de un `<svg>` en línea con su `pointer-events` (un relleno `transparent` cuenta, `none` no); el trazo se
mide sin juntas ni extremos, el texto por la celda de cada carácter (el destino es el `<text>`, no su `tspan`) y las
máscaras no recortan la puntería.
Los trazados, líneas y polígonos llevan marcadores (`marker-start`, `-mid`, `-end` y `marker`, con `orient`,
`markerUnits`, `viewBox`, `context-fill`/`context-stroke` y `paint-order`), y `<mask>` recorta por luminancia o, con
`mask-type: alpha`, por opacidad. El texto se coloca carácter a carácter (`x`, `y`, `dx`, `dy`, `rotate`,
`textLength`, `text-anchor`) y es lo mismo que miden los scripts. Los patrones (`<pattern>`) se repiten en rellenos y
trazos, y las pinturas heredan de su plantilla (`href`).

Con scripts (clásicos y módulos, en el orden del estándar: bloqueantes, `defer`, `async`, `document.write`), medido en release en
diez sitios reales: primer pintado entre 85 y 285 ms desde la cabecera (GitHub, 0,8 s, porque antes
compila 68 módulos; The Guardian, 2,5 s), `load` entre 175 ms y 1,1 s (The Guardian, 4,3 s), 18 a 126 MB de memoria privada por página y de 2,5 a 16 ms por fotograma al desplazar. Funcionan el buscador
con sugerencias y los menús de Wikipedia, Hacker News, rust-lang.org y el aviso de cookies de El País. The Guardian monta ya sus
componentes con módulos. GitHub muestra la lista de archivos y el README, y DuckDuckGo sus resultados (los dos exigen
`Intl`). Stack Overflow no pasa de la verificación de Cloudflare, que usa los globales
de un marco en blanco (`contentWindow.eval`).

Lo que inserta el parser llega a los `MutationObserver` como en Chrome: un registro `childList` por nodo nuevo
(elementos, texto y comentarios, no el texto que se añade a un nodo ya insertado ni lo que va dentro de `<template>`),
entregado antes de cada script, cada 4096 cambios (un trozo enorme no hace crecer la lista ni la cola sin límite), al
acabar cada trozo de la red y antes de `DOMContentLoaded`. Lo que escribe `document.write` genera sus registros en el
acto, como cualquier cambio del script (`takeRecords` y el script escrito ya los ven), también si el observador se creó
en ese mismo script. Al rehacer `<selectedcontent>` se registra como Chrome: se vacía al entrar la opción seleccionada y
se rellena con las copias al cerrarse; lo quitado sigue vivo mientras lo sujete un registro. El parser solo anota si hay
observadores (sin ellos no cuesta nada). Los `MutationRecord` crean los envoltorios de sus nodos al leerlos: hasta
entonces solo sujetan los nodos (no se liberan ni se reutilizan). Los movimientos del algoritmo de adopción no generan
registros de retirada.

El documento es siempre del motor; la ventana de scripts lo recibe prestado, junto con la vista, mientras corre su
código, y las consultas de geometría y estilo que hace un script ven sus propios cambios.

No soportado o pendiente:
- Shadow DOM: estilo, layout, pintura y punteria usan el árbol aplanado; las `<link>` de hojas dentro de una sombra
  no se cargan.
- El `sheet` de un `<style>` puesto por un script dentro de una sombra se puede leer, pero cambiarlo desde el CSSOM
  no tiene efecto.
- Scripts que esperan a una hoja de delante (como en Chrome), diferencias: uno que se quita del documento mientras
  espera no corre (Chrome lo ejecuta); si su texto cambia mientras tanto corre el nuevo (Chrome, el original); los
  `async` escritos en la página no esperan; las hojas `xml-stylesheet` no se esperan; con los `defer` retenidos,
  `readyState` sigue en `loading` (Chrome: `interactive`).
- `document.open()` con el análisis de la red en marcha no hace nada (Chrome lo aborta).
- La petición de una hoja pendiente que se quita no se cancela: `load` la espera.
- Con scripts: los módulos que llegan juntos se compilan antes de pintar; las hojas que añade un script van al final de la
  cascada; `scroll` y `scrollend` se avisan para el documento, las cajas y los campos (pendiente:
  `scrollsnapchange` y `scrollsnapchanging`, con su interfaz `SnapEvent`); `IntersectionObserver` descuenta los recortes
  de los bloques contenedores, pero no `clip-path` ni `scrollMargin`; los valores usados de `getComputedStyle`
  solo cubren `width` y `height`; el aviso de validación nativo no sale si el envío lo inicia un clic.
- `Content-Security-Policy` (cabecera y `<meta>`, también el que pone un script) restringe scripts, imágenes, estilos,
  fuentes y medios.
- Al abrir un menú desplegable hecho con scripts puede quedar una franja sin repintar junto a él.
- Pendiente en el coste por pasada: cambiar `transform` vuelve a colocar la cadena de ancestros (Blink solo
  recalcula el desbordamiento), las cajas con barra de desplazamiento propia se colocan dos veces y no hay límites de
  relayout; las hojas de los árboles de sombra se recogen recorriéndolos tras cada cambio del DOM.
- Animaciones CSS: un elemento con `display: none` las mantiene (Chrome las cancela) y un recálculo completo reinicia
  las de los árboles de sombra.
- `<embed>` y `<object>` con algo que no sea una imagen (se muestra su contenido alternativo), `<meta name=viewport>` y hojas alternativas.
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
- Fuentes web: solo el texto que se pinta las pide (no el de `display: none` ni el de `<script>`), y las consultas de layout
  de los scripts no las buscan (lo hace la siguiente vuelta de la página, salvo con caras `local()` pendientes). En una
  página de vídeo de YouTube esa búsqueda se llevaba el 63 % del tiempo de CPU del renderer: recorría los megas de JSON de
  sus `<script>` tras cada cambio del DOM seguido de una lectura de geometría.
- Medido en release (mediana de 3, ms desde la cabecera del documento, caché fría; primer pintado / carga completa):
  es.wikipedia.org/wiki/España 284 / 1559 (Chrome 159 sin ventana: 318 / 351), github.com/rust-lang/rust 647 / 1022
  (605 / 392), www.apple.com/es/ 172 / 656 (219 / 537), duckduckgo.com/?q=rust 183 / 1586 (479 / 646). En Chrome la
  segunda cifra es `load`; aquí, además, que no quede trabajo en otros hilos.
- Tras cada pasada de estilos, la búsqueda de imágenes de los estilos y la de transiciones y animaciones solo miran
  los elementos restilados (el documento entero tras una pasada completa o con más de 20 000), y las referencias de los
  `<svg>` (`<use>`, `url(#...)`) se buscan en el índice de ids en vez de recorrer el documento en cada pintado. En los
  primeros 30 s de un vídeo de YouTube el trabajo del hilo de la página fuera de JavaScript bajó en torno a un tercio
  (perfil de muestreo); Chrome, en la misma carga: 2,4 s de scripts, 0,21 s de estilos y 0,18 s de layout.
- Los valores animados entran en la misma pasada de estilos que los cambios del DOM; transiciones y animaciones se
  deciden con el estilo sin animaciones (propias ni heredadas), como en Blink. El reloj de la vista no avanza dentro
  de una tarea de script, así que las consultas repetidas no restilan los elementos animados.
- Cambiar `class`, `style`, `id`, `title`, `role`, `tabindex`, `data-*` o `aria-*` no rehace cajas salvo que cambie
  el estilo con efecto en la colocación o el atributo se vea por `content: attr()`. En una página sintética de 120
  tarjetas en grid, una pasada sin cambios de caja baja de 1,2 millones de ciclos a unos 45 000, y cambiar el texto
  de una tarjeta, de 1,2-1,3 millones a 0,7.
- Imágenes de `<img>` fuera del documento: cargan, avisan con `load` o `error` y se liberan con la recolección de
  basura cuando nadie las referencia. La caché de imágenes es por página, no HTTP: una ya cargada no se vuelve a pedir.
- `getComputedStyle` recalcula los estilos pendientes sin forzar el layout, salvo para valores que dependen de él
  (`width`, `height`, pistas de grid) o con consultas de contenedor.
- Transiciones y animaciones CSS avisan con todos sus eventos (`transitionrun/start/end/cancel`, `animationstart/iteration/end/cancel`)
  con `propertyName` o `animationName` y `elapsedTime`; una transición interrumpida sigue desde el valor que mostraba y, al
  invertirse, se acorta como en la especificación. También en pseudoelementos (`::before`, `::after` y los demás con
  estilo propio), con `pseudoElement` en sus eventos. `getAnimations()` las da como `CSSTransition` y `CSSAnimation`.
  Un elemento con `display: none` no tiene animaciones; el que está dentro de otro así, sí (Chrome no).
- `border-image`, `background-blend-mode`; máscaras de CSS por luminancia en las cajas HTML.
  `backdrop-filter` no se aplica
  dentro de un grupo con opacidad, mezcla o filtro propios, ni a más de dos niveles.
- `scroll-padding` y `scroll-margin` se aplican al saltar a un fragmento, en `scrollIntoView()` y con `scroll-snap`.
- Filtros SVG (`filter`, `url(#id)` en SVG y en HTML): sin `feImage`, `feTile`, `feTurbulence`, `feDisplacementMap`,
  `feConvolveMatrix` ni las primitivas de luz (con alguna, el `<filter>` entero no se aplica), sin `<filter>` de otro
  archivo y sin `backdrop-filter: url()`. Bajo un giro o un sesgo se calculan en ejes del dispositivo. En HTML la caja
  de referencia es la de borde del elemento, como dice la norma (Chrome le suma sus descendientes posicionados o
  transformados); en un elemento en línea partido, cada trozo lleva la suya, y un
  elemento con `visibility: hidden` no pinta su filtro.
- `filter` en un contenedor no afecta a los `<iframe>` que tiene dentro (se componen aparte), a diferencia de Chrome.
  Sí llega a imágenes de otro origen y a vídeos y WebGL dentro de la capa.
- SVG: `foreignObject`, `textPath`, animaciones y patrones en el relleno de texto. Un `<image>` dentro de
  un archivo de símbolos ajeno solo se ve si es una URL `data:`. Los marcadores no dan puntería. Un patrón o degradado heredado con `context-fill` o `context-stroke` usa la caja de cada forma, no la del
  elemento que da el contexto. Un archivo `.svg` abierto directamente se muestra como una imagen: sin DOM ni scripts.
- Formularios: `pattern`, selectores de archivo, fecha y color, `datalist`; texto de los campos sin bidi.
- Arrastrar y soltar, `accesskey` y desplazamiento automático al seleccionar; en `contenteditable` hace falta
  JavaScript (la edición la hace la ventana de scripts; ver `webapi.md`).
- `:visited` marca los enlaces seguidos en el propio documento y los que indique el anfitrión. Dentro de un elemento
  con `filter` o `backdrop-filter` los enlaces se pintan como no visitados, para que el tiempo del filtro no lo delate
  (Chrome sí los pinta). Las mezclas (`mix-blend-mode`) no llevan esa condición.
- La página no pide `/favicon.ico` si no lo declara.
