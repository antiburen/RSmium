# pdf

**Resumen:** visor de PDF propio en construcción (`rsm-pdf`). Hecho: F0 (léxico, límites, presupuesto y
arneses de fuzz y del corpus de pdf.js) y F1 (objetos, xref, reparación, object streams, filtros y cifrado
estándar). Hasta que el visor exista y funcione (fin de F3),
`navigator.plugins` y `navigator.mimeTypes` siguen vacíos y `navigator.pdfViewerEnabled` es false, como
manda HTML para un navegador sin visor de PDF.

Diseño:
- El PDF se interpreta y se pinta en un renderer con sandbox, con origen opaco y proceso aparte (clave
  `pdf`, sitio de nivel superior y perfil), nunca en el navegador. El broker solo transporta los bytes.
- El visor está escrito en Rust y pinta con `rsm-gfx`; no crea runtime de JavaScript.
- Por defecto los PDF se abren en el navegador; un ajuste los descarga (y entonces plugins vacíos y
  `pdfViewerEnabled` false).

Fases:
- F0, hecha: crate, capas y `prohibido`, `Limits` y `Budget`, léxico, escritor de PDF de prueba, fuzz por
  mutación y suite `pdfjs`.
- F1, hecha y revisada (hallazgos de la revisión corregidos, cada uno con su prueba en `tests/limites.rs`): objetos y objetos indirectos; xref clásica, streams de
  xref, híbridos y cadena `/Prev` (la sección más nueva gana); reparación recorriendo el archivo (sin tabla,
  posiciones falsas, `/Root` que no es el catálogo) y búsqueda del objeto en la tabla reconstruida cuando la
  original miente; object streams; filtros Flate, LZW, ASCIIHex, ASCII85, RunLength y Brotli (ISO/TS 32001)
  con predictores PNG y TIFF (DCT, JPX, JBIG2 y CCITT pasan sin decodificar a F2); manejador de seguridad
  estándar R2–R6 (RC4, AES-128, AES-256) con contraseña de usuario o de propietario, por CNG; árbol de páginas
  con herencia y ciclos. Medido con el corpus de pdf.js (1 132 PDF): abren 1 120 (los 10 que faltan piden
  contraseña de verdad, más 2 dañados a propósito), dan páginas 1 115 y decodifican todos sus contenidos
  1 114; los 5 cifrados de contraseña conocida abren con ella (RC4 R3, R4 y AES-256 R6).
  Profundidad común de carga y resolución para todo el documento, parámetros de filtro resueltos un solo
  nivel, el diccionario de un object stream no depende de objetos comprimidos, los fallos de carga se
  recuerdan, los recursos heredados se comparten entre páginas y la memoria de los objetos analizados se cobra
  al presupuesto.
- F2: pintura (trazados, color, imágenes, Form XObjects, sombreados, transparencia básica, fuentes estándar,
  TrueType y CFF, apariencias de anotaciones). Revisión de seguridad al final.
- F3: integración (tipo MIME, proceso, visor, zoom, desplazamiento, descarga, marcos y `<embed>`, ajuste);
  aquí se anuncian los plugins.
- F4: Type1, Type0/CID y CMaps, ToUnicode, búsqueda, selección, copia y enlaces.
  Apuntado para F4: con cifrado parcial (`/Identity` en `/StmF` o `/StrF`, `/StrF` distinto de `/StmF`,
  ataques tipo PDFex), lo que llega sin cifrar no podrá disparar enlaces, formularios ni envíos.
- F5: impresión (diálogo del sistema) e índice. Revisión de seguridad al final.

No soportado o pendiente:
- Todo lo de F2 a F5.
- Cifrado: manejadores de clave pública y contraseñas no ASCII en R6 (sin SASLprep: dos archivos del corpus,
  `issue21579.pdf` y `saslprep-r6.pdf`); los adjuntos cifrados con `/EFOpen` no se abren (el documento sí).
- PDF de más de 512 MB (se ofrecerá descargarlos); carga progresiva de linealizados.
- JavaScript de PDF: fuera de la v1, sin decidir para después. Punto de extensión apuntado: las acciones
  `/JS` y los `/AA` de documento, página y campos se reconocerán en F4 al leer acciones y se ignorarán;
  si un día se ejecutan, será en un realm propio sin acceso al DOM de ninguna página, como hace Chrome.
- Formularios rellenables, JBIG2, CCITT, JPX, CMaps CJK predefinidos, carga por rangos y color ICC (v2).

Pruebas: `cargo test -p rsm-pdf`. Corpus externo: el de pdf.js (`test/pdfs`, Apache 2.0), versión fijada en
`pruebas/suites.txt`; se descarga aparte con `RSM_PDFJS_DIR` y nunca entra en el repositorio ni en el
binario. Mínimos de la suite en `pruebas/minimos.txt` (`pdfjs lexico`, `abiertos`, `paginas`, `contenidos` y
`contrasena_correcta`).
