# rsm-webapi-dom

DOM suelto para scripts, separado de `rsm-webapi-core` (que lo llama por la tabla `Areas`).

| Modulo | Que |
|---|---|
| `traversal` | `TreeWalker`, `NodeIterator`, `NodeFilter` y el ajuste de los iteradores al quitar nodos |
| `markup` | serializacion HTML y XML (`innerHTML`, `outerHTML`), analizador XML, `DOMParser`, `XMLSerializer` |
