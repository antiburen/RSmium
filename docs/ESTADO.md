# Estado

| Crate | Estado |
|---|---|
| dom | Árbol en arena con ids generacionales, recorridos iterativos y pruebas |
| html | Parser HTML completo (tokenizador, construcción del árbol, fragmentos, serialización, codificaciones) |
| el resto | En desarrollo o pendiente |

## html

Conformidad medida con html5lib-tests: tokenizador 7042/7042; construcción del árbol 1788/1792.
Los 4 fallos son casos `<?...` que el estándar actual trata como instrucciones de procesamiento.

No soportado:
- Codificaciones CJK heredadas (gbk, gb18030, big5, euc-jp, iso-2022-jp, shift_jis, euc-kr): esas páginas se leen como windows-1252.
- Shadow DOM declarativo (`shadowrootmode`), custom elements, sanitizer y parseo especulativo.
- Asociación de controles con su formulario durante el parseo.
- Informe de errores de parseo.
- A partir de 512 elementos abiertos, el contenido más profundo se aplana como hermanos.
