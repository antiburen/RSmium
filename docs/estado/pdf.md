# pdf

**Resumen:** visor de PDF propio en construcción (`rsm-pdf`). Hecho: F0 (léxico, límites, presupuesto y
arneses de fuzz y del corpus de pdf.js). Hasta que el visor exista y funcione (fin de F3),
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
- F1: objetos, xref (tablas, streams, `/Prev`, reparación), object streams, filtros (Flate, LZW, ASCIIHex,
  ASCII85, RunLength, predictores; DCT con `rsm-image` en F2) y cifrado estándar. Revisión de seguridad al final.
- F2: pintura (trazados, color, imágenes, Form XObjects, sombreados, transparencia básica, fuentes estándar,
  TrueType y CFF, apariencias de anotaciones). Revisión de seguridad al final.
- F3: integración (tipo MIME, proceso, visor, zoom, desplazamiento, descarga, marcos y `<embed>`, ajuste);
  aquí se anuncian los plugins.
- F4: Type1, Type0/CID y CMaps, ToUnicode, búsqueda, selección, copia y enlaces.
- F5: impresión (diálogo del sistema) e índice. Revisión de seguridad al final.

No soportado o pendiente:
- Todo lo de F1 a F5.
- JavaScript de PDF: fuera de la v1, sin decidir para después. Punto de extensión apuntado: las acciones
  `/JS` y los `/AA` de documento, página y campos se reconocerán en F4 al leer acciones y se ignorarán;
  si un día se ejecutan, será en un realm propio sin acceso al DOM de ninguna página, como hace Chrome.
- Formularios rellenables, JBIG2, CCITT, JPX, CMaps CJK predefinidos, carga por rangos y color ICC (v2).

Pruebas: `cargo test -p rsm-pdf`. Corpus externo: el de pdf.js (`test/pdfs`, Apache 2.0), versión fijada en
`pruebas/suites.txt`; se descarga aparte con `RSM_PDFJS_DIR` y nunca entra en el repositorio ni en el
binario. Medido en F0: los 1 132 PDF del corpus pasan el léxico sin pánico y dentro de su presupuesto.
