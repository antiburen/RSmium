//! Instrucciones de la CPU tras APIs seguras: pistas de cache (`prefetch`) y SIMD (`simd`).
//!
//! Es uno de los pocos crates con `unsafe` (ver `docs/RULES.md`, regla 3), y solo por instrucciones de la CPU:
//! nada del sistema operativo (eso es `rsm-sys`), para que funcione igual en Windows y en Linux. Cada bloque
//! `unsafe` lleva `// SAFETY:` (clippy lo exige) y queda detras de una funcion segura: ningun llamador puede
//! causar comportamiento indefinido con argumentos validos de Rust.
//! Sin `std` (`#![no_std]`, sin ningun `extern crate`): ni sistema de archivos, ni red, ni procesos. La CPU se
//! detecta con `CPUID` y `XGETBV` (modulo `cpu`).
#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

#[cfg(target_arch = "x86_64")]
mod cpu;
pub mod prefetch;
#[cfg(target_arch = "x86_64")]
pub mod simd;

pub use prefetch::prefetch_read;
