# dom

**Resumen:** Árbol en arena con ids generacionales, recorridos iterativos, árboles de sombra con slots y árbol aplanado, y pruebas.

`getElementById` (del documento, de fragmentos y de raíces de sombra), `element_by_id` y el acceso por nombre de la ventana
(`window.<id>`, y `name` en marcos, `embed`, `form`, `img` y `object`) usan un índice de elementos por `id` y `name` que se
crea la primera vez que se pide y se pone al día con los cambios de atributos y de nodos, sin recorrer el documento. Hasta
1 048 576 entradas; con más, se busca recorriendo.

Vida de los nodos separados: los envoltorios de un árbol viven o mueren juntos (cada uno enlaza con el guardián del árbol,
que tiene el conjunto de todos, y el recolector lo sigue). Dos casos en los que un nodo que la página aún puede pedir se
libera antes de tiempo:
- Una `NodeList` estática (`querySelectorAll`) sujeta el árbol del nodo en el que se pidió, no sus nodos: si uno se quita
  del árbol después y nada más lo alcanza, la lista devuelve `null` en su sitio.
- Un rango dentro de una raíz de sombra o del contenido de una plantilla guarda el guardián del árbol de cuando se puso: si
  luego se separa el anfitrión y nada más lo alcanza, los extremos quedan en `null`.
