# dom

**Resumen:** Árbol en arena con ids generacionales, recorridos iterativos, árboles de sombra con slots y árbol aplanado, y pruebas.

`getElementById` (del documento, de fragmentos y de raíces de sombra) y `element_by_id` usan un índice de elementos por `id`
que se crea la primera vez que se pide y se pone al día con los cambios de atributos y de nodos, sin recorrer el documento.
Hasta 1 048 576 entradas; con más, se busca recorriendo como antes.
