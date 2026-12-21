# pdf

**Resumen:** visor de PDF propio en construcción (`rsm-pdf`). Hecho: F0 (léxico, límites, presupuesto y
arneses de fuzz y del corpus de pdf.js), F1 (objetos, xref, reparación, object streams, filtros y cifrado
estándar), F2 (pintura de páginas a una display list de `rsm-gfx`) y F3 (visor en el navegador, en su
proceso, con barra, zoom, desplazamiento y descarga, también en `<embed>`, `<object>` y marcos). Con el visor
activado, `navigator.plugins` anuncia las 5 entradas de PDF de Chrome y `navigator.pdfViewerEnabled` es true.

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
  Tras las dos revisiones: profundidad común de carga para todo el documento; parámetros de filtro, cajas de
  página, `/Rotate` y `/Encrypt` (con su `/CF`) se leen sin copiar lo grande (solo escalares y cadenas, 64
  claves por diccionario como mucho); toda copia que hace `resolve` se cobra al presupuesto, igual que la
  memoria de los objetos analizados; el diccionario de un object stream no depende de objetos comprimidos;
  los fallos de carga se recuerdan salvo los que dependen del contexto (`Error::Context`); los recursos
  heredados se comparten entre páginas. El léxico cobra un paso por token y uno por cada 16 bytes, con
  1,5·10⁸ pasos por documento: unas cinco pasadas sobre un archivo de 512 MB. Las claves repetidas de un
  diccionario de más de 32 se buscan en un conjunto (antes, el análisis era cuadrático).
- F2, hecha y revisada (con los arreglos de la tercera, la cuarta y la quinta revisión): `Document::render(página, escala, fuentes)`
  interpreta el contenido y graba una display list de `rsm-gfx` en píxeles de dispositivo (recorte, `/Rotate`
  y escala).
  - Trazados, relleno no nulo y par-impar, trazos con grosor, extremos, uniones y discontinuas, recortes,
    pila `q`/`Q` y `cm`.
  - Color: gris, RGB, CMYK (conversión ingenua), Lab, ICCBased por su número de componentes o su
    `/Alternate`, Indexed, Separation y DeviceN con funciones de tipo 0, 2, 3 y 4 (la calculadora
    PostScript se aplana a saltos, sin recursión).
  - Imágenes de 1 a 16 bits con `/Decode`, máscaras de stencil, `/Mask` por clave de color y por imagen,
    `/SMask`, imágenes en línea y DCT por `rsm-image`; se reducen a 16 Mpx como mucho.
  - Form XObjects con su `/BBox` y `/Matrix`, grupos de transparencia, modos de fusión, alfa constante y
    máscaras suaves de luminosidad y de alfa (se rasterizan aparte).
  - Sombreados 1 a 7 (`sh` y patrones): axiales y radiales como degradados de `rsm-gfx`, de función como
    imagen y mallas como polígonos planos; patrones de teselas, pintados una vez y repetidos.
  - Texto: modos de pintura 0 a 7 (el recorte con glifos de contorno), `Tc`, `Tw`, `Tz`, `TL`, `Ts` y
    `TJ`; fuentes Type3, TrueType y CFF incrustadas (el CFF desnudo se envuelve en un sfnt mínimo) y las 14
    estándar y no incrustadas sustituidas por fuentes del sistema (Arial, Times New Roman, Courier New,
    Symbol y Segoe UI Symbol) a través de `FontSource`. Las codificaciones estándar y la lista de glifos
    salen de ISO 32000-2 anexo D, Adobe TN 5176 y la Adobe Glyph List (BSD); las genera
    `crates/pdf/tools/gen_nombres.py` a partir de las tablas de pdf.js (Apache 2.0).
  - Contenido opcional (`/OCProperties` con `/OFF`, `/OC` en `BDC` y en XObjects, `/OCMD` con `/P`) y
    apariencias `/AP /N` de las anotaciones (sin las ocultas).
  - Límites (constantes en `render.rs`): escala 64, lado 32 768 px, 1 M elementos de display list, 200
    recortes y capas abiertos, 1 M segmentos por trazado, 16 384 teselas por relleno, 32 máscaras suaves por
    página de 4 Mpx y 4 096 anotaciones. Cada pintada tiene su presupuesto (volver a pintar no gasta el del
    documento): `Limits::max_page_steps` (2·10⁸ pasos), `max_page_bytes` (512 MB) y `max_ops_per_page`
    (2·10⁶ operadores, glifos incluidos). Un paso son unos 10 ns medidos en release, para que lo peor
    cueste 1 a 2 s por página con el tope entre analizar y rasterizar. Se cobran:
    - el contenido: 12 pasos por token (más uno por cada 16 bytes), 40 por operador, 130 por glifo
      más uno por punto de su contorno, `gs` 160 (más n² con n entradas: se buscan una a una),
      `Tf` 100, la búsqueda de un recurso dos por cada entrada de su categoría, cada espacio de
      color con parámetros 300 (DeviceN y Separation, 600; la tabla de un Indexed, uno por cada dos
      bytes), cada sombreado 2 000 al analizarlo y otros tantos al pintarlo, cada `Do` 256, cada
      evaluación de función, cada color nuevo de una imagen (64 más su función) y la carga de cada
      fuente (4 096 pasos más uno por cada 16 bytes del programa);
    - las imágenes: 3 pasos por píxel decodificado (5 con 16 bits o Lab; también la máscara suave),
      y en JPEG 2 por píxel, 9 por bloque de 8×8, uno por bloque en cada scan (un progresivo puede traer miles casi
      vacíos) y 128 bytes de coeficientes por bloque a la memoria;
    - lo que costará rasterizar lo grabado (`render/cost.rs`), dentro del recorte y la página: cada
      relleno o recorte 200 pasos, cada trazo 400; cada segmento tras aplanar (con la tolerancia de
      `rsm-gfx`) 2, y uno por cada 8 segmentos y baldosa de 256×32 que toca su caja; 1,5 por cada fila
      o columna que cruzan sus lados; y un paso por cada 4 píxeles de su caja (2,25 veces si no es un
      rectángulo derecho; la de un trazo, con su grosor), más los tramos de las discontinuas;
    - dibujar una imagen, 4 veces más por píxel que un relleno (9 girada), más uno por cada 16
      imágenes distintas ya grabadas (el grabador de `rsm-gfx` las busca una a una); un degradado, 5
      veces más; cada capa de opacidad, grupo o máscara suave, 1,5 veces el área en que se
      rasteriza, y una con modo de mezcla, 12. La capa de un relleno, trazo o imagen se recorta a la
      caja de lo que pinta (también dentro de las teselas). Cada tesela de un patrón se cobra antes de
      grabarla, por el área que ocupan sus elementos donde cae en la página; los píxeles de imágenes
      de más de cuatro componentes, a un paso (y uno por cada cuatro componentes con más de 128 bits
      por píxel).

    Medido con un banco de casos hostiles (operadores sueltos, recursos, glifos, trazos y rellenos de
    todas las formas, recortes, sombreados, imágenes de todos los tipos, JPEG progresivos, redibujos):
    todos quedan entre 1 y 12 ns por paso con el equipo cargado (alguna medida suelta, hasta 18), de 0,2 a 2 s por página al tope. La memoria que
    reserva la pintura (datos, muestras de funciones, RGBA de imágenes y su copia, los polígonos de las
    mallas, 312 bytes por elemento de la lista, medidos, y 8 por punto reservado de sus trazados) va a
    `max_page_bytes`. Los recursos se buscan sin copiar su categoría, copiar un objeto directo grande se
    cobra como uno indirecto, y los heredados (formularios, patrones y glifos Type3 sin `/Resources`) se
    comparten sin copiarse. Las fuentes (las
    directas, por sus recursos y su nombre, hasta 64; y sus programas por referencia), los sombreados y el contenido de los
    formularios (hasta 32 MB) se cargan una vez por pintada; las funciones con referencia, una vez por
    documento. Las cachés del documento se vacían al pasar de `Limits::max_cache_bytes` (128 MB).
    Al pasarse un límite, la página se queda con lo pintado y lo dice en `Rendered::error`; lo que no se
    pudo pintar se cuenta en `Rendered::skipped`, y el trabajo hecho, en `Rendered::work`.
  - Corpus de pdf.js (3 primeras páginas a escala 1; `RSM_PDF_ESCALA` la cambia): se pintan sin error
    1 114 documentos y 874 dejan tinta, igual a escala 0,5 y 2.
- F3, hecha a falta de revisión:
  - Una respuesta `application/pdf` o `text/pdf` (por su `Content-Type`, nunca por olfateo) se abre en el
    visor (`rsm-renderer`, `pdf_view.rs`) en lugar del motor de páginas. Va a un proceso aparte del visor
    (`SiteKey::for_pdf`), uno por sitio del PDF, sitio de la pestaña y perfil: origen opaco, sin scripts, sin
    compartir proceso con el sitio que lo sirve ni con PDF de otros sitios incrustados en la misma página.
    Un proceso del visor solo carga PDF de su sitio, y uno de páginas nunca carga un PDF.
  - Barra con página actual (se escribe el número y Intro; Escape cancela), zoom − y + por escalones del
    25 % al 500 %, Ajustar (al ancho, sin ampliar por encima del 100 %) y Descargar; en ventanas estrechas
    la descarga queda en una flecha y, por debajo de ~370 px, desaparece el grupo de zoom (queda el del
    navegador). Rueda, flechas, Av Pág, Re Pág, espacio, Inicio y Fin; el zoom conserva el sitio.
  - Pinta solo las páginas visibles, una por `tick`, a la resolución de la pantalla (hasta 16 Mpx por
    página) y guarda los mapas de bits hasta 192 MB, soltando primero los más lejanos.
  - Descargar pide al navegador que guarde el documento (`ToBrowser::SaveDocument`, sin URL: la pone el
    navegador). Solo lo atiende si viene de un proceso de clave `pdf`, tras una pulsación real del usuario
    y con URL http, https, file o data; la descarga es de la pestaña de arriba.
  - Estados: cargando, documento de más de 256 MB, descarga incompleta, protegido con contraseña (aún no se
    pide) y dañado; cada uno con su mensaje y la descarga a mano.
  - `<embed>`, `<object>` e `<iframe>` con un PDF se abren como marcos con el visor dentro. Como en Chrome,
    el visor es un complemento: lo frena `object-src` (o `default-src`) de quien lo incrusta y no se carga
    en un documento con `sandbox` ni en un marco con él. Diferencia: `frame-src` se aplica también a
    `<embed>` y `<object>` (el navegador no distingue el elemento; Chrome solo mira `object-src`).
  - Ajuste «Abrir los PDF en el navegador» (activado por defecto). Desactivado, el PDF se descarga, los
    marcos con PDF se bloquean, `navigator.plugins` y `navigator.mimeTypes` quedan vacíos y
    `pdfViewerEnabled` es false. Activado, se anuncian como Chrome: «PDF Viewer», «Chrome PDF Viewer»,
    «Chromium PDF Viewer», «Microsoft Edge PDF Viewer» y «WebKit built-in PDF», cada uno con
    `application/pdf` y `text/pdf` (`crates/webapi/src/plugins.rs`).
- F4: Type1, Type0/CID y CMaps, ToUnicode, búsqueda, selección, copia y enlaces.
  Apuntado para F4: con cifrado parcial (`/Identity` en `/StmF` o `/StrF`, `/StrF` distinto de `/StmF`,
  ataques tipo PDFex), lo que llega sin cifrar no podrá disparar enlaces, formularios ni envíos.
- F5: impresión (diálogo del sistema) e índice. Revisión de seguridad al final.

No soportado o pendiente:
- Todo lo de F4 y F5. Del visor: contraseñas, rotar, modo de dos páginas, miniaturas, texto
  seleccionable, búsqueda (F4) e impresión (F5); los fragmentos `#page=` y `#zoom=` se ignoran.
- Pintura: Type1 incrustada y Type0/CID (F4: hasta entonces su texto no se pinta); acentos por `seac` en
  CFF (falta en `rsm-text`); los glifos Type3 no recortan en los modos 4 a 7; el trazo con patrón pinta
  color liso; los radiales sin `/Extend` de círculos no concéntricos son aproximados; JPX, JBIG2 y CCITT se
  ven como un hueco gris; CMYK y espacios ICC sin gestión de color (v2); sin sobreimpresión ni grupos
  aislados y knockout exactos.
- Cifrado: manejadores de clave pública y contraseñas no ASCII en R6 (sin SASLprep: dos archivos del corpus,
  `issue21579.pdf` y `saslprep-r6.pdf`); los adjuntos cifrados con `/EFOpen` no se abren (el documento sí).
- PDF de más de 256 MB en el visor (se ofrece descargarlos); carga progresiva de linealizados.
- JavaScript de PDF: fuera de la v1, sin decidir para después. Punto de extensión apuntado: las acciones
  `/JS` y los `/AA` de documento, página y campos se reconocerán en F4 al leer acciones y se ignorarán;
  si un día se ejecutan, será en un realm propio sin acceso al DOM de ninguna página, como hace Chrome.
- Formularios rellenables, JBIG2, CCITT, JPX, CMaps CJK predefinidos, carga por rangos y color ICC (v2).

Pruebas: `cargo test -p rsm-pdf`; el visor, `cargo test -p rsm-renderer --lib pdf_view`, y de extremo a
extremo, `cargo test -p rsmium --test frames pdf_` (marco con su proceso, pintura, descarga y ajuste). Corpus externo: el de pdf.js (`test/pdfs`, Apache 2.0), versión fijada en
`pruebas/suites.txt`; se descarga aparte con `RSM_PDFJS_DIR` y nunca entra en el repositorio ni en el
binario. Mínimos de la suite en `pruebas/minimos.txt` (`pdfjs lexico`, `abiertos`, `paginas`, `contenidos` y
`contrasena_correcta`).
