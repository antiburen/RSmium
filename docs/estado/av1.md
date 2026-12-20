# av1

**Resumen:** decodificador de AV1 para imagenes fijas (AVIF): tramas intra de 8, 10 y 12 bits, 4:2:0,
4:2:2, 4:4:4 o monocromo, con todas las herramientas intra (intrabc incluido), matrices de cuantizacion,
desbloqueo, CDEF y restauracion. Escalar y sin `unsafe`. Los filtros trabajan en su sitio por franjas: unos
4 B por pixel en 4:2:0 de 8 bits (medido: pico de 7,1–7,3 B/px en todo el proceso con el lienzo RGBA).

Contrastado con los vectores de libaom (primera trama de cada uno, suma MD5 exacta): 171 de 175 de 8 bits
(`av1-1-b8-00-quantizer-00` a `63`, `av1-1-b8-01-size-*` de 16x16 a 226x226, `02-allintra`,
`04-cdfupdate`, `05-mv`, `06-mfmv`, `16-intra_only-intrabc-extreme-dv`, `22-svc-L1T2`, `24-monochrome`; los 4
restantes son capas espaciales, que se rechazan) y los 65 de 10 bits salvo los 2 de grano de pelicula. En el
repositorio, `in_place_filters_match_full_copies` fija las sumas de 12 flujos sinteticos con CDEF y
restauracion. 596 AVIF reales de 23 sitios (Shopify, IKEA, Le Monde, The Guardian, Framer...): se decodifican
todas salvo 2 de 24–33 MP que pasan del tope de memoria del motor, y coinciden con las versiones JPEG o WebP
que sirve el mismo sitio (24–60 dB). Imagenes AVIF de muestra de link-u (zorro y kimono, 4:2:0 y
monocromas, anchos y altos impares, giros y espejos): entre 36 y 42 dB de PSNR contra el PNG original.

No soportado o pendiente:
- Superresolucion y capas espaciales (ninguna de las 596 AVIF reales medidas las usa).
- Grano de pelicula: se ignora.
- Velocidad: escalar y en un hilo. Medido con `imgtool benchdir` (compilacion release, maquina compartida):
  las 596 reales a 104 ns por pixel de media (9,6 MP/s), 90 de 4:2:0 de 8 bits a 94 ns/px y 5 de 4:4:4 de
  alta calidad a 340 ns/px (CDEF y la restauracion ya leen de bloques con margen); dav1d en Chrome es del
  orden de 10 veces mas rapido. Pendiente: transformada en i32, desbloqueo, varios hilos por tesela.
