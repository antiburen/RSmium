//! Fuentes, shaping y rasterizado de glifos.
//!
//! - [`font`]: lector OpenType (glyf, CFF/CFF2, cmap, GSUB/GPOS, variaciones, COLR/CPAL,
//!   colecciones, WOFF/WOFF2).
//! - [`db`]: base de fuentes del sistema, seleccion CSS y fallback.
//! - [`unicode`]: propiedades y algoritmos UAX 9, 14 y 29.
//! - [`shape`] / [`shaper`]: shaping de tramos y API para layout.
//! - [`raster`] / [`glyph`]: rasterizado por cobertura y cache de mascaras.
//!
//! No soportado (pendiente de declarar en `docs/STATUS.md`):
//! - Shaping indico/brahmico (reordenacion, silabas, `dev2` etc.): se aplican solo los rasgos
//!   genericos; tampoco Khmer/Myanmar/USE. Saltos de linea de tailandes/lao/jemer sin diccionario.
//! - Hinting TrueType/CFF (el texto se dibuja sin hinting, con antialiasing en gris).
//! - Texto vertical (vmtx solo se lee), `sbix`, `CBDT/CBLC`, `SVG `, `MVAR`, `avar` v2,
//!   variaciones de COLRv1 (se usan los valores por defecto), `seac` de CFF.
//! - Colecciones dentro de WOFF2.
//! - Cursiva/negrita sinteticas: inclinacion fija y engorde por dilatacion horizontal.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod db;
pub mod font;
pub mod glyph;
pub mod raster;
pub mod shape;
pub mod shaper;
mod system;
pub mod unicode;

pub use db::{FaceInfo, FamilyName, FontDb, FontQuery, FontSource, FontStyle};
pub use font::{Font, FontBytes, FontError, Tag};
pub use glyph::{GlyphCache, GlyphMask, GlyphRenderOptions, Synthesis};
pub use shape::ShapedGlyph;
pub use shaper::{ShapedRun, TextShaper, TextStyle, VMetrics};
pub use system::SystemFace;
