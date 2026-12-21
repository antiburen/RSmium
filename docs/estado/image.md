# image

**Resumen:** PNG y APNG, JPEG, GIF, WebP, BMP e ICO; animaciones bajo demanda; codificadores PNG y JPEG (baseline 4:2:0, para el lienzo).

Contrastado con un decodificador independiente: PNG, GIF, BMP, ICO y WebP coinciden; JPEG dentro de ±3 por canal.

No soportado o pendiente:
- JPEG aritmético, jerárquico, sin pérdida y de 12 bits.
- Perfiles de color ICC (PNG, JPEG, WebP); de PNG solo se expone gAMA.
- La decodificación reducida de JPEG difiere de otras implementaciones en bordes duros.
- Los límites acotan el lienzo, no todos los buffers internos (JPEG y WebP sin pérdida usan memoria adicional).
- Velocidad de decodificación por debajo de las bibliotecas de referencia (libjpeg-turbo, zlib), medida a
  1920×1080 en un hilo: JPEG 4:2:0 al 40 %, JPEG progresivo al 60 % y PNG al 64 %. WebP y GIF van a la par.
  Pendiente de optimizar con datos de perfilado cuando el navegador cargue páginas reales.
