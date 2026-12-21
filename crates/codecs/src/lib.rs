//! Decodificadores propios de audio y video (los codecs de WebM y MP3).
//!
//! Escritos desde las especificaciones (RFC 6716 para Opus, ISO/IEC 11172-3 y 13818-3 para MP3).
//! Toda entrada es hostil: ni panicos ni reservas dictadas por la entrada, y la aritmetica de
//! punto fijo se hace con operaciones envolventes explicitas donde la especificacion admite
//! desbordamiento. SIMD solo por `rsm_sys::simd`.
#![forbid(unsafe_code)]

mod dsp;
pub mod mp3;
pub mod opus;
pub mod vp9;
