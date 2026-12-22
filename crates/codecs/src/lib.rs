//! Decodificadores propios de los codecs de WebM, para el proceso de medios.
//!
//! Escritos desde las especificaciones (RFC 6716 para Opus). Toda entrada es hostil: ni panicos
//! ni reservas dictadas por la entrada, y la aritmetica de punto fijo se hace con operaciones
//! envolventes explicitas donde la especificacion admite desbordamiento. SIMD solo por
//! `rsm_arch::simd`.
#![doc(test(attr(forbid(unsafe_code))))]
#![forbid(unsafe_code)]

mod dsp;
pub mod opus;
pub mod vp9;
