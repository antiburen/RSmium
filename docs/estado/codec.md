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
