//! WebGL sin dependencias: compilador de GLSL ES a HLSL ([`glsl`]), limites y valores que se
//! exponen a la pagina ([`caps`]).
//!
//! Todo es codigo seguro y puro: no toca la GPU. Lo usan el renderer (que valida y genera las
//! ordenes) y el proceso de GPU (que las vuelve a validar como hostiles y las ejecuta).
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod caps;
pub mod gl;
pub mod gl2;
pub mod glsl;
pub mod pixels;
pub mod query;
