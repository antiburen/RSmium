//! Proceso de GPU del navegador: compone las ventanas y decodifica video con DXVA, en su propio
//! proceso aislado. Ver [`gpu`].
//!
//! Interno del navegador: `rsmium` lo reexporta como `rsmium::gpu` y arranca el proceso.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod gpu;
