# av1

**Resumen:** decodificador de AV1 para imagenes fijas (AVIF): tramas intra de 8 bits, 4:2:0 o monocromo, con
todas las herramientas intra, desbloqueo, CDEF y restauracion. Escalar y sin `unsafe`.

Contrastado con los vectores de libaom (primera trama de cada uno, suma MD5 exacta): 170 de 175 coinciden
(`av1-1-b8-00-quantizer-00` a `63`, `av1-1-b8-01-size-*` de 16x16 a 226x226, `02-allintra`,
`04-cdfupdate`, `05-mv`, `06-mfmv`, `22-svc-L1T2`, `24-monochrome`); los 5 restantes son intrabc y capas
espaciales, que se rechazan como no soportados. Imagenes AVIF de muestra de link-u (zorro y kimono, 4:2:0 y
monocromas, anchos y altos impares, giros y espejos): entre 36 y 42 dB de PSNR contra el PNG original.

No soportado o pendiente:
- 10 y 12 bits, 4:2:2 y 4:4:4 (el codigo es general, falta probarlo y abrirlo).
- Superresolucion, matrices de cuantizacion, intrabc, capas espaciales.
- Grano de pelicula: se ignora.
- Velocidad: sin medir ni optimizar (escalar, un hilo; la transformada reserva por bloque).
