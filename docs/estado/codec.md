# codec

**Resumen:** inflate, zlib, gzip, brotli, zstd (de una vez y en streaming), compresor deflate, CRC32, Adler32, base64.

Contrastado con implementaciones independientes de brotli y zlib: 1518 casos de descompresión y 200 de compresión. zstd: igual que libzstd en 600 tramas aleatorias y en los vectores `golden-decompression` del repositorio de zstd; ventana máxima de 8 MiB y comportamiento ante errores medidos en Chrome.

No soportado: brotli de ventana grande, zlib con diccionario preestablecido y zstd con diccionario (Chrome tampoco los usa en HTTP).
