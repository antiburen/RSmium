# html

**Resumen:** Parser HTML completo (tokenizador, construcción del árbol, fragmentos, serialización, codificaciones).

Conformidad medida con html5lib-tests: tokenizador 7042/7042; construcción del árbol 1788/1792.
Los 4 fallos son casos `<?...` que el estándar actual trata como instrucciones de procesamiento.

No soportado:
- Codificaciones CJK heredadas (gbk, gb18030, big5, euc-jp, iso-2022-jp, shift_jis, euc-kr): esas páginas se leen como windows-1252.
- Sanitizer. El análisis especulativo (pedir lo que viene detrás de un script que bloquea) lo hace el motor (ver engine). El Shadow DOM declarativo (`<template shadowrootmode>`) sí se analiza, salvo en el
  análisis de fragmentos (como en el estándar; no hay `setHTMLUnsafe`).
- Los custom elements no se construyen al crearlos el parser: se mejoran al empezar la siguiente tarea (ver webapi).
- Informe de errores de parseo.
- A partir de 512 elementos abiertos, el contenido más profundo se aplana como hermanos.
