//! El lado del navegador de lo que se reproduce: los reproductores del proceso de medios y la
//! descarga por rangos de lo que reproducen ([`media`]), la mezcla del audio de las pestanas
//! ([`mixer`]) y lo que se recuerda de los formatos de la GPU ([`gpu_memory`]).
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod gpu_memory;
pub mod media;
pub mod mediastream;
pub mod mixer;
