# gfx

**Resumen:** Display list con formato binario validado y rasterizador por software en paralelo, por tiles y por zonas dañadas.

Cifras medidas a 1920×1080 con texto denso (13 000 glifos): 1,9 ms por fotograma con 16 hilos y 5,7 ms con uno.

No soportado o pendiente:
- Sin aceleración por GPU: todo el rasterizado es por software (la composición por GPU está diseñada en `docs/GPU.md`).
- Bordes `dotted`, `dashed`, `groove` y `ridge` aproximados; las uniones de trazos pueden oscurecerse ligeramente.
- Los glifos de color rotados o sesgados se dibujan como contorno en el color del texto.
