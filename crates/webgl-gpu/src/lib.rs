//! Ejecutor de ordenes de WebGL sobre Direct3D 11. Es lo que corre en el proceso de GPU: recibe
//! el flujo de ordenes del renderer, lo decodifica, lo vuelve a validar con el mismo estado de
//! GL que el renderer ([`rsm_webgl::gl::State`]) y lo ejecuta. Cualquier orden mal formada o que
//! no pase la validacion significa que el renderer miente: el contexto se pierde y no se ejecuta
//! nada mas.
//!
//! Lo que Direct3D no hace como GL se resuelve aqui: abanicos y bucles de lineas se pasan a
//! listas con indices; los indices de 8 bits a 16; los atributos que Direct3D no lee tal cual
//! (enteros sin normalizar, tres componentes de 8 o 16 bits) se convierten a reales; `clear` con
//! tijera o mascara dibuja un rectangulo; el lienzo sin alfa mantiene el alfa a 1.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

mod exec;
mod server;

pub use exec::{Budget, DEFAULT_BUDGET, Executor, Lost, ReadBack};
pub use server::{Server, VideoDraw};
