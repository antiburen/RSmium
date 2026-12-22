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
- Velocidad: escalar, sin `unsafe` ni SIMD explicito. Medido en ciclos de CPU, la mejor de 3
  pasadas por imagen, con la version anterior y la nueva alternadas imagen a imagen en el mismo proceso (99
  de las AVIF reales, 80 MP; maquina compartida): 0,59 veces los ciclos de antes (de unos 360 a unos 215
  ciclos por pixel en el peor turno, de 265 a 156 en el mejor). Por fases, en la ultima medida: teselas
  (prediccion, coeficientes y transformada) 37 ns/px, desbloqueo 24, CDEF 20; la conversion a RGBA de
  rsm-image va aparte. Lo que se hizo:
  - CDEF por filas enteras de tamano fijo, con las sumas de la direccion en i32 (caben con muestras de 8
    bits) y la entrada copiada por filas (de 43 a 21 ns/px).
  - DCT especializada por tamano (angulos e indices fijos al compilar) y la inversion de bits con
    intercambios, sin copia (de 19 a 12,5 ns/px).
  - Desbloqueo: cada linea se lee una vez, las mascaras de las cuatro lineas de un borde van juntas y los
    filtros anchos salen de sumas acumuladas sobre las cuatro a la vez.
  - Simbolos: los bits se leen de una reserva de 64 en vez de uno a uno.
  - Prediccion intra en un bufer reutilizado (antes se vaciaban 16 KB por bloque) y escrita por filas, y la
    suma del residuo tambien por filas.
  - Hilos (`Limits::threads`, 1 por defecto; rsm-image pide los nucleos hasta 4 con `set_decode_threads`):
    - Teselas: una por hilo, cada una con su propio decodificador del tamano de la tesela (planos y
      datos por bloque solo de su rectangulo), que al acabar se copia a la trama. Las teselas no leen
      fuera de si mismas (la disponibilidad de los vecinos se corta en el borde de la tesela); con
      intrabc, que puede apuntar a cualquier parte, van en un hilo. Si una falla, sale el error de la
      primera que fallo, como en un hilo. En las AVIF reales, 216 de 824 tramas tienen varias teselas
      y suman el 72 % de los pixeles.
    - Desbloqueo y CDEF por franjas. Los bordes de un paso del desbloqueo no se pisan (cada filtro es
      como mucho tan largo como las transformadas de sus dos lados), asi que el vertical va por grupos
      de franjas de 64 filas y el horizontal por franjas con 8 filas de margen encima, pares e impares
      por separado; CDEF por grupos de filas de superbloques, con las dos filas sin filtrar de encima
      y de debajo de cada grupo copiadas antes.
    - Hilos con el ambito de la llamada; si no se puede crear uno, los demas hacen su parte. Las
      tramas de menos de 128 Kpx usan uno. La memoria de cada hilo (el decodificador de la tesela mas
      grande; unas 70 filas para los filtros) cuenta en `max_bytes`, y una prueba comprueba que lo
      reservado cabe en lo contado.
    - Medido en tiempo de pared con 4 hilos (maquina compartida): los filtros solos, de 0,74 a 0,92
      veces el tiempo de un hilo (99 AVIF reales); las teselas ademas, de 0,81 a 0,86 veces el de los
      filtros solos (las 596). En un hilo, los ciclos como antes (1,004 a 1,006).
    - La restauracion sigue en un hilo: solo 14 de las 824 tramas reales la usan, y es el 0,5 % del
      tiempo total (el 24 % en esas 14). No compensa todavia (regla 11).
  - Probado y descartado, por no ganar: saltar las mariposas con entradas cero (1,06 veces los ciclos) y
    columnas constantes cuando solo la primera fila de coeficientes tiene datos (neutro, +-1 %).
  dav1d 1.5.1 (con su ensamblador, un hilo), medido igual sobre los mismos 99 flujos, va a unos 23 ciclos por
  pixel: seguimos unas 6 o 7 veces por detras. Pendiente: SIMD (con deteccion en tiempo de
  ejecucion, que necesita `unsafe` fuera de este crate).
