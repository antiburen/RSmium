# codec

**Resumen:** inflate, zlib, gzip, brotli (de una vez y en streaming), compresor deflate, CRC32, Adler32, base64.

Contrastado con implementaciones independientes de brotli y zlib: 1518 casos de descompresión y 200 de compresión.

No soportado: brotli de ventana grande y zlib con diccionario preestablecido.
