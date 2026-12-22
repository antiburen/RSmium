# codec

**Resumen:** inflate, zlib, gzip, brotli, zstd (de una vez y en streaming), compresor deflate, CRC32, Adler32, base64.

Contrastado con implementaciones independientes de brotli y zlib: 1518 casos de descompresión y 200 de compresión. zstd: igual que libzstd en 600 tramas aleatorias y en los vectores `golden-decompression` y `golden-decompression-errors` del repositorio de zstd; ventana máxima de 8 MiB y comportamiento ante errores medidos en Chrome.

No soportado: brotli de ventana grande, zlib con diccionario preestablecido y zstd con diccionario (Chrome tampoco los usa en HTTP).

## zstd frente a libzstd con datos dañados

Prueba diferencial (60 000 entradas mutadas, semilla fija) contra libzstd 1.5.7 en streaming: ningún caso en que libzstd dé error y nosotros no, ni salidas distintas. Las diferencias que quedan son todas en el otro sentido: datos que la especificación declara inválidos, que 1.5.7 aún acepta y que zstd rechaza desde después de 1.6.0 (`doc/decompressor_permissive.md` de zstd, cambios de diciembre de 2026):

- flujos Huffman que no se consumen exactamente (el decodificador rápido de cuatro flujos de libzstd, con BMI2, no lo comprueba, y el de dos símbolos por consulta perdona el último símbolo);
- descripciones FSE que leen bits pasado el final, de un solo símbolo, o que nombran pesos de Huffman mayores de 11;
- árboles de Huffman de 12 bits;
- bloque RLE con ventana 0 y tamaños de contenido 2^64-1 y 2^64-2.

Hacemos lo que hace zstd hoy, que es lo que dice la especificación. Dos más dependen de cómo le lleguen los datos a libzstd: un bloque comprimido de tamaño 0 y un último bloque vacío con un tamaño de contenido distinto del declarado los acepta si la trama le llega a trozos y los rechaza si le llega entera con su tamaño (su camino de una pasada); los rechazamos siempre. Ese mismo camino de una pasada no aplica el límite de ventana de 8 MiB; nosotros sí, siempre.

Cada comprobación del decodificador está cubierta por una prueba que falla sin ella: de 47 mutaciones mueren 37 (`zstd_case_verdicts`, con casos elegidos por mutación y comprobados con libzstd mediante `gen_fixtures.py --casos`, y pruebas con tramas hechas a mano). Las 10 que sobreviven quitan una de dos comprobaciones que se cubren entre sí a propósito (por ejemplo, el tamaño de los literales y el del bloque entero) o un límite que otra comprobación posterior ya impone.

## Rendimiento de zstd

Decodificación en streaming a trozos de 64 KiB, mejor de varias vueltas alternas con libzstd 1.5.7 (también en streaming) en la misma máquina, con otros procesos cargando la CPU (las cifras bailan ±5 puntos):

| Archivo | Nuestro | libzstd |
|---|---|---|
| código fuente, 100 MB, nivel 3 | 816–847 MB/s (84–89 %) | 955–971 MB/s |
| palabras aleatorias, 50 MB, nivel 3 | 658–688 MB/s (77–80 %) | 821–894 MB/s |
| código fuente, 100 MB, nivel 19 | 670–697 MB/s (82–84 %) | 819–826 MB/s |
| palabras aleatorias, 50 MB, nivel 19 | 511–559 MB/s (75–79 %) | 685–710 MB/s |

La ventana va en dos mitades que se intercambian en vez de moverse (sin copiar 8 MiB cada 4 MiB): no cambia la velocidad de forma medible, pero quita esas copias y la memoria que tocaban. Lo que queda frente a libzstd está en el bucle de secuencias y en Huffman:

- libzstd lee la tabla de la siguiente secuencia y pide a la caché el origen de la copia antes de necesitarlo (`prefetch`); en Rust eso es `core::arch::_mm_prefetch`, que es `unsafe`. Medido en una copia aparte: en nivel 19, donde las copias van lejos, sube 5–15 puntos (89–94 %); en nivel 3 baja 7–10 (copias cercanas, ya en caché, y el aviso cuesta).
- Su decodificador de Huffman de cuatro flujos está en ensamblador con BMI2; el nuestro, en Rust seguro, comprueba límites en cada consulta.
- Las copias con comodín de 16 bytes necesitan holgura al final del búfer: la tenemos, pero cada acceso sigue llevando su comprobación de límites.

Pasar del ~80–85 % sin `unsafe` no parece posible; con `prefetch` (en `rsm-sys`) se ganaría en niveles altos y se perdería en bajos. Queda a decisión.

## gzip y brotli frente a Chrome

`Content-Encoding: gzip` va como en Chrome (`GzipSourceStream`): inflate sin CRC ni longitud, el pie se salta sin mirarlo (y puede faltar), lo que siga se ignora (también un segundo miembro) y las banderas reservadas de la cabecera se descartan. El formato `Gzip` de la API sigue siendo estricto para quien lo use fuera de HTTP.

Salida acotada: `Decoder::set_output_piece` limita lo que saca cada llamada; la red usa 256 KiB y vuelve a llamar mientras quede. Inflate se para entre símbolos, zstd entre bloques (128 KiB) y brotli también en medio de una orden: sus literales y su copia se pueden dejar y seguir, así que una copia de 16 MiB sale a trozos. Antes, 809 bytes de `br` salían en una sola pieza de 640 MiB.

Ventana de inflate y brotli: anillo de la ventana más 16 bytes, con holgura detrás, siempre inicializado: las copias van a trozos de 16 bytes o duplicando el patrón con copias sin solape, sin `unsafe`. Brotli lo dimensiona con la longitud del meta-bloque, como la referencia. Las tablas de Huffman y las FSE de zstd se construyen sin reservas auxiliares y las de inflate reutilizan la del bloque anterior. CRC-32 con 16 tablas (×1,3 frente a 8 tablas).

Medido en ciclos de CPU del proceso (la máquina está cargada y el reloj de pared varía mucho), con decodificación en streaming: trozos de 32 KiB y salida de 64 KiB en el arnés en C con el zlib de Chromium (`inflate_fast` por trozos, SSE2) y brotli 1.2.1; mejor de 4 rondas alternas. Porcentaje = velocidad nuestra frente a la de Chrome:

| | CSS | HTML | JS | JSON |
|---|---|---|---|---|
| gzip | 75 % | 67 % | 82 % | 74 % |
| brotli q11 | 61 % | 68 % | 61 % | 64 % |
| brotli q5 | 62 % | 62 % | 66 % | 62 % |

Flujos pequeños (0,6–24 KB de texto, decodificador nuevo por flujo y en el mismo hilo, como los de la red), mejor de 10 rondas alternas:

| | 600 B | 2 KB | 8 KB | 24 KB |
|---|---|---|---|---|
| gzip | 115–124 % (antes 65–69) | 94–109 % (77–85) | 95–99 % (87–88) | 91–95 % (88–92) |
| brotli q11 | 56–60 % (30–38) | 56–60 % (36–44) | 52–55 % (46–48) | 47–54 % (43–50) |
| brotli q5 | 46–48 % (29–31) | 41–47 % (34–37) | 39–44 % (38–41) | 38–41 % (36–40) |

Las cifras de antes son las del código previo medido con el mismo arnés: la bajada frente a la tabla anterior de flujos pequeños es del arnés (otro corpus), no de la fusión con main, que mide igual. Qué lo ha subido, medido con el perfil por líneas:

- Tablas de Huffman del tamaño de las de la referencia: raíz de 8 bits para todos los alfabetos de brotli (eran 10 para órdenes y distancias) y de 5 para el código de longitudes (era 8); en inflate 9 para literales y 6 para distancias, como zlib (eran 10 y 8). Llenarlas era el 38–47 % de un flujo de 600 bytes.
- Sin segunda pasada sobre la tabla si ningún código pasa de la raíz, y las longitudes a cero (casi todas en las 704 órdenes de brotli) se saltan de 8 en 8.
- El anillo de inflate empieza en 4 KiB y crece hasta la ventana; los anillos de ventana pequeña (hasta 64 KiB) que deja un flujo terminado quedan para el siguiente del mismo hilo, a ceros (nada de un flujo pasa a otro), como mucho 2 por hilo. Reservar el anillo entero estrenaba páginas en cada flujo (el heap devuelve al sistema los bloques de más de 32 KiB). El búfer de tablas de brotli también se guarda, uno por hilo.

Lo que queda en brotli es el bucle de órdenes (orden, distancia, literales), el mismo que en los flujos grandes.

### Bucle de órdenes de brotli, primer paso

Perfil por instrucción frente a brotli 1.2.1 con el mismo muestreador. La referencia gasta el 17,6 % en copias de 16 bytes, el 12 % en decodificar símbolos y un 9 % en estrenar las páginas del anillo de cada flujo. Nosotros gastábamos lo mismo en copias pero con el doble de ciclos, y además:

- `Result<Step>` de la distancia volvía por memoria, escrito a trozos y leído de una vez: la espera de reenvío del almacén era el 7,5 % de las muestras.
- En cada literal se recargaban los punteros de `Meta` y `Window` y se elegía el modo de contexto.

Cambios, ciclos de Rust antes → después (C apenas varía):

- Distancia y código de orden en línea: del −14 % al −21 %.
- Literales con un solo árbol en los 64 contextos del tipo de bloque (todos los flujos pequeños q5) sin calcular el contexto.
- Si la orden no cambia de bloque, el bucle de literales fija una vez el trozo de salida, el mapa (`&[u8; 64]`) y una tabla de contexto `CTX[modo][p1] | CTX[modo][256 + p2]`. Esa tabla se calcula al compilar a partir de las del RFC.
- Decodificación con los bits ya garantizados (una comprobación por nivel), y órdenes seguidas con el lector de bits en una copia local.

| | 600 B q5 / q11 | 8 KB q5 / q11 | 24 KB q5 / q11 | 2 MB q5 / q11 |
|---|---|---|---|---|
| ciclos | −12 % / −3 % | −23 % / −10 % | −26 % / −19 % (JS) | −22 % / −21 % |
| frente a Chrome | ~60 % / ~57 % | 50 % / 51 % | 46 % / 44 % (JS) | 68 % / 70 % |

Salida idéntica en 332 flujos (300 aleatorios con calidad y ventana al azar), con piezas y trozos de entrada variados.

Qué lo ha subido: bucle rápido de inflate como `inflate_fast` (sin puntos de control, varios literales por recarga, bits extra sin comprobar una vez garantizados: gzip un 10 %); copias de 16 bytes sin llamar a `memmove` (brotli un 3,5 %); todas las tablas de un meta-bloque de brotli en un solo búfer reutilizado (flujos pequeños un 2 %). Probado sin ganancia y deshecho: tabla de órdenes desglosada, tabla de distancias precalculada (la carga dependiente cuesta más que la aritmética), mapa y árboles fijados por racha de literales, una sola rama en la decodificación de Huffman, recargar solo con menos de 15 bits en brotli, y un anillo de 64 KiB para inflate (1,5 % a cambio de 32 KiB).

### Bucle de órdenes de brotli, segundo paso

- Camino rápido (`fast_loop`): posición, lector de bits y estado del bloque en variables locales y el anillo prestado una vez; copias de uno o dos trozos fijos de 16 bytes. Cerca del final de la entrada es el mismo bucle con cada lectura comprobada (`CHECKED`), que deshace hasta el punto de control; ya no hay un camino aparte orden a orden.
- Tabla de códigos de orden calculada al compilar (bases, bits extra y contexto de distancia) y raíz fija de 8 bits en todos los árboles, también los de un solo símbolo (cuestan sus 256 entradas en la cuenta de trabajo de tablas).
- Cabeceras: los códigos de prefijo se construyen desde la lista de símbolos usados (sin recorrer el alfabeto), la raíz se llena doblando, los búferes de un meta-bloque (tablas, mapas, árboles, lista) pasan al siguiente y al siguiente flujo del hilo, y el anillo del último meta-bloque se pide justo (mínimo 1 KiB). Un flujo pequeño reserva memoria 2 veces (antes unas 10).
- Recargar el acumulador de literales solo con menos de 15 bits (en este bucle sí gana; en el del primer paso no).
- inflate: en su bucle rápido, el anillo prestado una vez y la posición en una variable local.

Velocidad frente a Chrome (mismo arnés de flujos pequeños: HTML, CSS, JS y texto, ventanas pequeñas y grandes; mejor de 25 rondas alternas). La máquina estaba cargada al 100 % y cada cifra baila ±10 puntos:

| | 600 B | 2 KB | 8 KB | 24 KB | 2 MB |
|---|---|---|---|---|---|
| brotli q11 | 85–98 % (antes 64–71) | 83–89 % (68–80) | 75–82 % (71–75) | 87–100 % (83–103) | 88 % (88) |
| brotli q5 | 92–101 % (44–63) | 81–104 % (65–84) | 75–84 % (64–70) | 74–110 % (68–101) | 87 % (82) |

"Antes" es el primer paso. gzip, frente al primer paso: entre un 2 y un 12 % menos ciclos (HTML de 24 KB, 1–3 % más).

Probado sin ganancia y deshecho: tabla de distancias por meta-bloque (neutra, y peor en 2 MB q11).

Lo que falta en 8–24 KB es el propio bucle, que se lleva del 65 % (HTML q11) al 84 % (JS q5) de las muestras: decodificar la distancia (25 % en JS q5), el código de orden (21 %) y los literales (14 %). Son cadenas de decodificaciones que dependen una de la anterior, más las comprobaciones de límites. Después van las palabras del diccionario (8 % en HTML q11), `memcpy`/`memset` (volcar la salida y estrenar el anillo), llenar las tablas y leer los códigos de prefijo (5 % cada uno).

Comprobado: las pruebas de `brotli_fuzz.rs` comparan el camino rápido con uno orden a orden (solo en pruebas) sobre flujos generados, válidos y hostiles, partidos y cortados en cada byte y con la salida limitada. Además, 14 541 flujos válidos generados (12 000 al azar y 2541 de diccionario) dan la misma salida con brotli 1.2.1. Corregido de paso: una palabra del diccionario podía pasar del tope de salida, y un bloque sin comprimir que lo pasaba daba una salida parcial distinta según los trozos de entrada. Diferencia conocida: aceptamos bits de relleno distintos de cero tras el último meta-bloque y la referencia los rechaza.

Memoria pico (decodificador y salida, entrada a trozos de 512 bytes como la red; medida antes del anillo que crece, que la baja en los flujos pequeños): gzip 100–107 KiB (antes 513–587; Chrome 41 KiB, el decodificador solo ocupa unos 53), brotli como Chrome (JS grande 4,7 MiB, antes 8,2; Chrome 4,6).

Pendiente, cuando `rsm-arch` esté en main (instrucciones de CPU con `unsafe` aislado): copias con SIMD de 32 bytes, `prefetch` del origen de las copias lejanas y CRC-32 con PCLMULQDQ (plegado sin tablas, varias veces más rápido).

Corregido de paso en brotli: un cambio de bloque con códigos largos y 24 bits extra podía dejar el acumulador casi vacío y el símbolo siguiente daba `Truncated` con entrada de sobra (prueba `block_switch_leaves_bits_for_the_next_symbol`). Y con salida por piezas, un flujo cortado devuelve ahora los literales de la orden a medias antes del error, como la referencia.
