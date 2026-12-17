# rsm-text

Fuentes OpenType (TrueType, CFF/CFF2, variables, color, WOFF/WOFF2), base de fuentes del sistema,
shaping, bidi, saltos de linea y rasterizado de glifos.

## Dependencias permitidas
`rsm-codec` (WOFF/WOFF2).

## Interfaz publica
`Font`, `FontDb` (`FontQuery`, seleccion CSS y fallback), `TextShaper`/`ShapedRun`, `GlyphCache`,
`unicode` (UAX 9, 14 y 29), `raster`.

## Invariantes de seguridad
- Las fuentes web son hostiles: cada tabla se valida contra su longitud; los programas CFF y los
  grafos de COLR tienen limites de profundidad y de operaciones.
- La cache de glifos tiene presupuesto en bytes.

## Como probarlo
`cargo test -p rsm-text`. Con `RSM_UCD_DIR` se pasan los archivos de conformidad de Unicode.
No esta en el humo: lo cubre `rsm-engine --test lifecycle`.

## Archivos clave
`src/font/`, `src/db.rs`, `src/shaper.rs`, `src/shape.rs`, `src/raster.rs`, `src/glyph.rs`,
`src/unicode/` (tablas generadas por `tools/gen_unicode.py`).
