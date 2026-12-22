//! Proceso de medios del navegador: decodificadores del sistema (Media Foundation) sobre datos
//! hostiles, en su propio proceso aislado. Ver [`media`].
//!
//! Interno del navegador: `rsmium` lo reexporta como `rsmium::media` y arranca el proceso.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod media;
