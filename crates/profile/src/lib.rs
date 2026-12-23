//! Perfil del navegador: carpeta y archivos del perfil cifrados, `localStorage` particionado,
//! contrasenas y direcciones guardadas, descargas e idioma de la interfaz. Solo lo usa el broker.
//!
//! Interno del navegador: `rsmium` reexporta cada modulo con su nombre de siempre
//! (`rsmium::profile`, `rsmium::storage`...).
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod downloads;
pub mod locale;
pub mod passwords;
pub mod pending;
pub mod profile;
pub mod storage;
