# Estado

| Crate | Estado |
|---|---|
| dom | Árbol en arena con ids generacionales, recorridos iterativos y pruebas |
| html | Parser HTML completo (tokenizador, construcción del árbol, fragmentos, serialización, codificaciones) |
| url | URL Standard completo, IDNA, orígenes y sitios (Public Suffix List) |
| sys | Ventanas con marco propio, IPC, memoria compartida, sandbox del renderer, TLS (Schannel), CNG y DPAPI |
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

## url

Conformidad medida con los datos de web-platform-tests: urltestdata 987/987, setters 284/284,
toascii 87/87, IdnaTestV2 2675/2675.

No soportado: consultas con codificación distinta de UTF-8.

## sys

El sandbox se comprueba con un proceso hijo real: sin red (tampoco loopback), sin acceso a la carpeta
del usuario, sin crear ni abrir procesos y sin portapapeles; solo IPC y memoria compartida.
La validación de certificados TLS no se puede desactivar; la revocación se comprueba con fallo suave.

No soportado o pendiente:
- Gestos de touchpad de precisión (sin fases ni inercia) y arrastrar y soltar que no sea de archivos.
- Diálogos de archivo modernos (se usa el diálogo clásico).
- Certificados de cliente, pinning y Certificate Transparency.
- La renegociación de TLS 1.2 no está probada contra un servidor real.
- El renderer recibe en su entorno las rutas del perfil del usuario (no puede acceder a ellas).
- Lanzar dos procesos a la vez puede filtrar un handle de tubería al otro hijo.
- Mica, color de título y bordes solo en Windows 11.
