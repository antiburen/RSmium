# layout

**Resumen:** Bloque, inline, flotados, posicionamiento, flexbox, tablas, grid y multicolumna básica; incremental, con hit testing y orden de pintado.

En flex y grid, un tramo de texto solo con espacios en blanco no forma elemento aunque `white-space` los conserve, como manda
CSS. `-webkit-box` vertical con `-webkit-line-clamp` es un bloque con las líneas recortadas y sus hijos en línea siguen en
línea (Chrome lo da como `flow-root`).

Como en Blink, el viewport conserva sus barras entre pasadas cuando el contenido dobla su alto: una página larga no se
coloca dos veces (sin barra y con ella) en cada cambio.

Geometría comparada con Chrome 159 (tolerancia de 1 px) en una batería propia: 308 de 315 casos (98 %).
En casos aleatorios: 99,5 % en los pequeños, 97,3 % en los medianos y 92 % en los muy grandes.

Capa superior: los diálogos modales (`showModal`), los popovers abiertos y los elementos a pantalla completa se colocan contra el bloque
contenedor inicial (su `position` pasa a `absolute` si no es `absolute` ni `fixed`) y se pintan encima de todo, en el orden en que
entraron, cada uno con su `::backdrop` justo debajo. La raíz a pantalla completa se queda donde está.

`text-wrap: balance` y `pretty` reparten las líneas como Chrome (menos hueco al cuadrado con las mismas líneas):
`balance`, el primer párrafo del bloque hasta un salto forzado, con seis líneas como mucho; `pretty`, las cuatro
últimas de cada párrafo que acabe en una palabra sola. No se aplican con flotados en medio del párrafo, palabras que
desbordan o `line-clamp` que corte. Diferencia conocida: Chrome no corta justo después de un `span` con `nowrap`
al equilibrar; aquí sí.

No soportado o pendiente:
- Modos de escritura verticales, `::first-line`, `::first-letter` y guionado automático.
- `column-span` y partir flex, grid o tablas entre columnas.
- Anotaciones `ruby`, perspectiva y 3D (se aplanan a 2D).
- Al partir una palabra no se vuelve a dar forma a sus letras (se nota en árabe).
- Más allá de 150 niveles de cajas, el contenido se aplana como hermanos.
- Las cajas salen del árbol aplanado (Shadow DOM), pero los contadores y la numeración de listas siguen el árbol del DOM.
- Consumo alto en páginas de mucho texto: unos 57 MiB para 10 000 párrafos.
- Una caja ajustada al contenido con `overflow: auto` no se ensancha al aparecer la barra de desplazamiento.
- Documento de derecha a izquierda más ancho que la ventana: lo que sobresale por la izquierda no se alcanza desplazando (el documento solo admite `scrollLeft` positivo).
- `scrollbar-gutter: stable both-edges` reserva el canal de un solo lado, como `stable`.
