//! Nucleos SIMD de los decodificadores de video (prediccion inter, filtro de bucle,
//! transformadas y sumas al destino) y de audio (`audio`) sobre `rsm_arch::simd`, sin `unsafe`. Cada uno da exactamente
//! el mismo resultado que su version escalar, que esta junto al decodificador que lo usa.

// Los bucles siguen los indices de las especificaciones, que son la referencia para revisarlos.
#![allow(clippy::needless_range_loop)]

pub(crate) mod audio;
pub(crate) mod kernels;
pub(crate) mod lf16;
pub(crate) mod mc;
pub(crate) mod txfm_x8;
