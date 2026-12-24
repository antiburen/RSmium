# rsm-webapi-dom

DOM suelto para scripts, separado de `rsm-webapi-core` (que lo llama por la tabla `Areas`).

| Modulo | Que |
|---|---|
| `all` | la clase de `document.all`, y `captureEvents`/`releaseEvents` |
| `traversal` | `TreeWalker`, `NodeIterator`, `NodeFilter` y el ajuste de los iteradores al quitar nodos |
| `aria` | reflejo de ARIA en `Element` y `ElementInternals` (cadenas y referencias a elementos) |
| `pointer` | captura del puntero (`setPointerCapture`) |
| `uievents` | miembros antiguos de los eventos de usuario, interfaces tactiles, `InputDeviceCapabilities` |
| `markup` | serializacion HTML y XML (`innerHTML`, `outerHTML`), analizador XML, `DOMParser`, `XMLSerializer` |
| `loose` | `moveBefore`, `getHTML`, `setHTMLUnsafe`, `parseHTMLUnsafe`, `caretPositionFromPoint`, `Selection.modify`, `scrollIntoViewIfNeeded` y miembros antiguos |
| `observers` | `ResizeObserver` e `IntersectionObserver`; sus objetivos los guarda el nucleo en sus objetos |
| `datatransfer` | `DataTransfer` y los eventos del portapapeles (`datatransfer.js`, que se crea al primer uso) |
| `xpath` | XPath 1.0 propio (`XPathEvaluator`, `XPathExpression`, `XPathResult`), con limites de tamano, profundidad, nodos y tiempo |
