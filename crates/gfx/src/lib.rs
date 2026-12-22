//! Display list y rasterizador 2D por software.
//!
//! - [`list`]: ordenes de dibujo y [`list::Builder`] para construirlas.
//! - [`codec`]: formato binario propio (la decodificacion valida todo).
//! - [`render`]: rasterizador BGRA8 premultiplicado por tiles y en paralelo, con zonas
//!   danadas y desplazamiento reutilizando pixeles.
//!
//! No soportado (pendiente de declarar en `docs/STATUS.md`): glifos de color bajo rotacion o
//! sesgo (se dibujan como contorno del color del texto), filtros SVG por URL, mascaras de imagen,
//! interpolacion de gradientes en espacios de color distintos de sRGB premultiplicado.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod blend;
pub mod codec;
pub mod colrpaint;
pub mod geom;
pub mod list;
pub mod paint;
pub mod path;
pub mod render;

pub use geom::{Color, IRect, Point, Rect, Transform};
pub use list::{BlendMode, BorderSide, BorderStyle, Builder, DisplayList, Filter, GlyphInstance, Gradient, Image, ImageQuality, Item, Paint};
pub use path::{LineCap, LineJoin, Path, Radii, Stroke};
pub use render::{Part, RenderOptions, RenderStats, Renderer, scroll};
pub use rsm_text::raster::FillRule;

/// Lado maximo de una imagen.
pub const MAX_IMAGE_DIM: u32 = 32768;
