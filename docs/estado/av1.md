# av1

**Resumen:** decodificador de AV1 para imagenes fijas (AVIF): tramas intra de 8, 10 y 12 bits, 4:2:0,
4:2:2, 4:4:4 o monocromo, con todas las herramientas intra (intrabc incluido), matrices de cuantizacion,
desbloqueo, CDEF y restauracion. Escalar y sin `unsafe`. Los filtros trabajan en su sitio por franjas: unos
1,5 B por pixel en 4:2:0 de 8 bits (medido: pico de 7,1–7,3 B/px en todo el proceso con el lienzo RGBA).

Contrastado con los vectores de libaom (primera trama de cada uno, suma MD5 exacta): 170 de 175 coinciden
(`av1-1-b8-00-quantizer-00` a `63`, `av1-1-b8-01-size-*` de 16x16 a 226x226, `02-allintra`,
`04-cdfupdate`, `05-mv`, `06-mfmv`, `22-svc-L1T2`, `24-monochrome`); los 5 restantes son intrabc y capas
espaciales, que se rechazan como no soportados. Imagenes AVIF de muestra de link-u (zorro y kimono, 4:2:0 y
monocromas, anchos y altos impares, giros y espejos): entre 36 y 42 dB de PSNR contra el PNG original.

No soportado o pendiente:
- Superresolucion y capas espaciales (ninguna de las 596 AVIF reales medidas las usa).
- Grano de pelicula: se ignora.
- Velocidad: sin medir ni optimizar (escalar, un hilo; la transformada reserva por bloque).
