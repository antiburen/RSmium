# css

**Resumen:** Parser, selectores nivel 4, cascada con capas, valores computados, invalidación, CSSOM y hoja UA.

Cifras con 50 000 elementos y 5 000 reglas: primer cálculo 400 ms, cambio de clase en un elemento menos de 0,1 ms,
777 bytes de estilo por elemento. `:visited` solo afecta a colores de pintura y nunca es visible para los scripts.
Las reglas se indexan por la clave más selectiva de su sujeto: entre varias clases, la que menos reglas comparten, y
un elemento personalizado antes que una clase de más de 32 reglas. Así las hojas encapsuladas por clases (Polymer con
Shady CSS, como YouTube: `.titulo.style-scope.ytd-video-renderer`) no hacen que cada elemento pruebe todas las reglas de
su componente: con 20 componentes de 40 reglas, de 368 429 selectores probados a 9 029. Los candidatos ya no se ordenan.
Una hoja de autor que se añade al final (sin capas) amplía la tabla de reglas en vez de rehacerla.

Recálculo en paralelo (estudiado y descartado por ahora): el estilo va en el hilo principal, como en Blink. Repartir el
emparejado de selectores entre hilos exigiría una tabla de átomos compartida (hoy es `thread_local` en `rsm-dom`), un
`Document` sin `RefCell`, `Arc` en la tabla de reglas, los selectores y los bloques de declaraciones, y una foto `Sync` de
los estados; la cascada, además, `ComputedStyle` en `Arc` en css, layout y engine. En YouTube el estilo es un 28 % de la
tarea larga tras abrir un vídeo (el emparejado, un 60 % de eso): el techo sería un 12-20 % de esa tarea, con el riesgo
de ralentizar el caso de un solo hilo. Lo que ya podía ir fuera del hilo principal (forma del texto, imágenes, pintado)
no llega al 1 % de su tiempo.

CSSOM: cada regla que se aplica tiene su interfaz (`CSSMediaRule`, `CSSImportRule`, `CSSKeyframesRule`,
`CSSNestedDeclarations`...), con `insertRule`/`deleteRule` en hojas y grupos, listas vivas, un solo objeto por regla y
`MediaList` que se escribe. `CSS.supports()` y `@supports` (con `selector()` y `at-rule()`) solo dicen que sí a lo que
tiene efecto: no a `::first-line`, `::first-letter`, `::backdrop`, `::file-selector-button`, `::-webkit-*` sin más,
`:playing` ni `:paused`, que se analizan pero no hacen nada. `element.style` y `getComputedStyle` enumeran lo que se
entiende de lo que enumera Chrome.

Nombres con prefijo: como Chrome 159, ninguno de `-moz-` (propiedades, valores, selectores ni reglas) y de `-webkit-`
solo los suyos, con sus gradientes antiguos (`-webkit-linear-gradient`, `-webkit-radial-gradient`,
`-webkit-gradient()`). `-webkit-font-smoothing`, `-webkit-text-size-adjust` y `-webkit-tap-highlight-color` se
guardan y se leen: en Windows y con ratón tampoco cambian nada en Chrome (el resalte al tocar no se pinta). Tras un
`::-webkit-*` que no existe aquí se admiten sus estados (`::-webkit-scrollbar-thumb:hover`) para no perder el resto de
la lista de selectores.

Propiedades registradas (`@property` y `CSS.registerProperty`, con `CSSPropertyRule`): el valor se computa según la
sintaxis (longitudes en px con la fuente del elemento, colores, ángulos, listas...), lo que no la sigue vale como
`unset`, las animaciones y transiciones interpolan por tipo y las de `inherits: false` no llegan a los hijos: cada
elemento las guarda en una capa de su mapa de variables que no se hereda, así que cambiarlas en un antepasado no
recorre su subárbol. Las hojas de los árboles de sombra no registran, como en Chrome.

Propiedades con efecto propio de este módulo y de quien lo usa: `scroll-snap-type`/`-align`/`-stop` (con
`scroll-padding` y `scroll-margin`, rueda, teclas, barra y scripts), `contain`, `contain-intrinsic-size`,
`content-visibility`, `-webkit-text-stroke`, `-webkit-text-security`, `text-emphasis` y las de SVG (`fill`, `stroke*`,
`stop-*`, `clip-rule`, `text-anchor`, `dominant-baseline`, `paint-order`, `marker*`, `mask-type`, `d`, `cx`, `cy`, `r`, `rx`, `ry`, `x`, `y`),
que van en la cascada como las demás; los atributos de presentación de SVG entran en ella con especificidad cero (`d`
no: lo lee quien lo dibuja).

No soportado o pendiente:
- CSSOM: `@page` (no se imprime) es un `CSSRule` sin más y las reglas desconocidas no se ven; no hay `CSSPageRule`,
  `CSSStyleProperties` ni `CSSFontFaceDescriptors`. `cssText` sangra los grupos anidados y escribe `@keyframes nombre {`
  algo distinto que Chrome. No se pueden insertar más reglas anidadas que las que admite el análisis
  (`HierarchyRequestError`).
- `@counter-style`, `@scope`, `@starting-style`; `style()` y `scroll-state()` en `@container`.
- Chrome tiene y aquí faltan: `app-region`, `box-decoration-break`, las cajas flexibles de 2009 (`-webkit-box-*` salvo
  `-webkit-box-orient`), `-webkit-box-reflect`, `-webkit-mask-box-image*`, `-webkit-border-*-spacing`,
  `-webkit-column-break-before`/`-after`, `-webkit-perspective-origin-x`/`-y`, `-webkit-transform-origin-x`/`-y`/`-z`,
  `-webkit-user-drag`, `-webkit-user-modify`, `-webkit-locale`, `-webkit-rtl-ordering`, `-webkit-text-combine`,
  `-webkit-text-decorations-in-effect`, `-webkit-hyphenate-character`, `initial-letter`, `interpolate-size`,
  `print-color-adjust`, `ruby-position`, `shape-outside`/`-margin`, `text-autospace`, `font-language-override`,
  `-webkit-cross-fade()`, `-webkit-line-break: after-white-space`, `:-webkit-drag`, `:-webkit-full-page-media`,
  `:-webkit-full-screen-ancestor`, `:window-inactive`, el estilo de las barras de desplazamiento y de las partes de los
  controles (`::-webkit-scrollbar`, `::-webkit-slider-thumb`...) y la consulta `(-webkit-transform-3d)`.
- `mask-mode` (las máscaras solo usan el canal alfa), `zoom`, shapes (`shape-outside`), `offset-*`; de `font-variant`
  solo `caps`.
- `scroll-snap`: no hay `pair` ni eventos `scrollsnapchange`/`scrollsnapchanging`; las posiciones no tienen en cuenta
  las transformaciones ni el `writing-mode` de `body` para el documento. `scrollIntoView` se aplica en la siguiente pasada del motor, no de inmediato.
- `content-visibility: auto` contiene como en el estándar, pero no deja de calcular ni pintar lo que está fuera de la
  vista (es una optimización); `hidden` no pinta.
- `text-emphasis`: en escritura vertical las marcas no cambian de lado.
- SVG: no hay `vector-effect`, `baseline-shift`, `alignment-baseline`, `flood-*`, `lighting-color` ni
  `shape-rendering` (`color-interpolation` solo cuenta en los gradientes, como atributo o en `style`); `width` y `height` de CSS no dan tamaño a las formas.
- `attr()` fuera de `content`, `path()` en `clip-path`, `dir=auto`.
- Estilos encapsulados: hojas por árbol de sombra (`<style>` y `adoptedStyleSheets`), `:host`, `:host()`,
  `:host-context()`, `::slotted()`, `::part()` y orden de los contextos de encapsulado; la herencia sigue el árbol
  aplanado. Sin `exportparts`. Las dependencias de las hojas de sombra no se registran: un cambio en un elemento de un
  árbol de sombra, anfitrión o asignado a un slot recalcula su subárbol; `:host-context()` no se invalida al cambiar
  los ancestros del anfitrión.
- Los valores se releen normalizados (`red` como `rgb(255, 0, 0)`), no como se escribieron.
- Invalidación acotada: un cambio de clase, id o atributo recalcula solo los elementos que pueden ser sujeto de los
  selectores afectados (`.abierto .menu` en `<html>` recalcula los `.menu`); un estado (`:hover`...) pedido junto a un
  nombre solo afecta a quien lo tiene; dentro de `:has()`, solo a las posibles anclas entre los ancestros y sus hermanos
  anteriores (y, si van seguidos de `+`/`~`, a sus hermanos posteriores); una hoja nueva o retirada cuyas reglas exigen
  todas algún nombre, son `:root` o cualquier hijo o descendiente de un nombre (`.menu > *`), solo a esos elementos (las
  `@font-face` no recalculan nada y las `@keyframes`, la raíz); insertar o quitar un nodo cuando solo hay dependencias del
  hermano contiguo (`+`, `:first-child`, `:last-child`, `:only-child`), a ese hermano y, de su subárbol, a los que
  pueden ser sujeto. Recalculan todo: hojas con capas, importaciones, anidamiento o `:has()`, y reglas cuyo sujeto no
  exige nombre (`*`) cuando cambia algo de lo que dependen.
- Si a un elemento solo le cambian variables (`--x`) o `visibility`/`pointer-events`, sus descendientes que no usan
  esas variables (con `var()`, por nombre) ni declaran esas propiedades las copian sin pasar por la cascada; los que
  declaran variables propias rehacen solo su mapa, y los que piden con `inherit` algo que no se hereda tambien las
  copian si al padre no le cambio nada mas. Las dependencias de hermanos dentro de un `:has()` las atienden sus anclas. Un `:has()` fuera
  del sujeto (`body:has(.x) .item`) y los cambios entre hermanos que bajan (`.a ~ .b .c`) recalculan del subárbol
  solo a los posibles sujetos; con un sujeto sin nombre tras un `:has()` (`.b > *`), el subárbol del compuesto de su
  izquierda. Cambiar un atributo, clase o id de un elemento que no puede cumplir el compuesto del
  `:has()` que lo pide (`:has(.precio[style])` y el `style` de otro elemento) no busca anclas. Si el sujeto no tiene nombre tras una dependencia de
  hermanos (`.card:first-child .t + *`), se recalculan los que siguen a un `.t` (o el subárbol de los `.t` con `>` o
  descendiente); los sujetos de esos subárboles se buscan una vez por pasada.
- Como en Blink, al comparar se apunta en cada padre si sus hijos dependen de su posición (`:nth-child`,
  `:last-child`...) o de un `+`/`~`. Insertar o quitar un hijo solo hace mirar a sus hermanos bajo esos padres, y
  por `+`/`~` solo si el nodo, o el elemento que queda antes del hueco, puede cumplir el compuesto de la izquierda
  (`.t` en `.t ~ .s`). Las marcas no se quitan aunque dejen de hacer falta.
- Insertar o quitar texto solo afecta a `:has()` si hay `:empty` dentro de él. Si a un elemento solo le cambia lo que
  no se hereda, de sus hijos se recalculan los que lo piden con `inherit`.
- En árboles de profundidad extrema, los selectores con búsquedas largas dejan de coincidir al agotar su presupuesto.
