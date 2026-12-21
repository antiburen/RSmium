# image

**Resumen:** PNG y APNG, JPEG, GIF, WebP, BMP e ICO; animaciones bajo demanda; codificador PNG.

Contrastado con un decodificador independiente: PNG, GIF, BMP, ICO y WebP coinciden; JPEG dentro de ±3 por canal.

No soportado o pendiente:
- JPEG aritmético, jerárquico, sin pérdida y de 12 bits.
- Perfiles de color ICC (PNG, JPEG, WebP); de PNG solo se expone gAMA.
- La decodificación reducida de JPEG difiere de otras implementaciones en bordes duros.
- Los límites acotan el lienzo, no todos los buffers internos (WebP sin pérdida usa memoria adicional). JPEG sale
  por bandas de una fila de MCU, ya orientado y sin planos de la imagen entera: un baseline de un solo scan guarda
  los coeficientes de una fila (40 MP: el RGBA y 1 MB más, como libjpeg-turbo); uno progresivo o de varios scans,
  los de toda la imagen, 2 bytes por muestra y hasta el doble de `max_bytes` (40 MP 4:2:0: 120 MB más que el
  RGBA, lo mismo que libjpeg-turbo, que también guarda bloques enteros). Reducido (1/2, 1/4, 1/8) el progresivo
  sigue guardando los bloques enteros: bastaría con su esquina y un mapa de los no nulos para refinar.
- Velocidad de decodificación por debajo de las bibliotecas de referencia (libjpeg-turbo, zlib), medida a
  1920×1080 en un hilo: JPEG 4:2:0 al 40 %, JPEG progresivo al 60 % y PNG al 64 %. WebP y GIF van a la par.
  Pendiente de optimizar con datos de perfilado cuando el navegador cargue páginas reales.
