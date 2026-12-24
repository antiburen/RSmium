//! El lado del navegador del proceso de GPU: lanzarlo, vigilarlo y componer en el las ventanas, el
//! video y WebGL ([`gpu`]), y el ritmo de los fotogramas ([`vsync`]).
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod gpu;
pub mod vsync;
