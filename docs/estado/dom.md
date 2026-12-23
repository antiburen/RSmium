# dom

**Resumen:** Árbol en arena con ids generacionales, recorridos iterativos, árboles de sombra con slots y árbol aplanado, y pruebas.

`getElementById` (del documento, de fragmentos y de raíces de sombra), `element_by_id` y el acceso por nombre de la ventana
(`window.<id>`, y `name` en marcos, `embed`, `form`, `img` y `object`) usan un índice de elementos por `id` y `name` que se
crea la primera vez que se pide y se pone al día con los cambios de atributos y de nodos, sin recorrer el documento. Hasta
1 048 576 entradas; con más, se busca recorriendo.

Vida de los nodos separados: los envoltorios de un árbol viven o mueren juntos (cada uno enlaza con el guardián del árbol,
que tiene el conjunto de todos, y el recolector lo sigue). Una `NodeList` estática y un rango sujetan lo que citan
aunque deje su árbol: la lista, mientras nada se va, solo el árbol; cuando un subárbol sale, pasa a sujetar uno a uno los
nodos suyos que iban dentro, y el rango, el árbol nuevo de sus extremos (`webapi-core/src/holds.rs`).

El texto de los nodos y los atributos se guarda en UTF-8: un surrogate suelto que escriba un script (atributo, nodo de
texto) se convierte en U+FFFD, y en otros navegadores se conserva. Pendiente.
