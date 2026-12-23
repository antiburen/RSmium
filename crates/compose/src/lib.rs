//! Grabacion de la display list de una pagina y composicion de sus fotogramas.
//!
//! El motor graba con [`display::Recorder`] y el anfitrion presenta con un [`Composer`]. No
//! sabe de DOM, estilos ni scripts.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

mod compose;
pub mod display;

pub use compose::*;

/// Marcos (`<iframe>`) con contenido por documento; los demas se quedan vacios.
pub const MAX_FRAMES: usize = 256;
