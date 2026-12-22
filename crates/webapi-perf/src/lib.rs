//! Linea de tiempo de rendimiento para scripts: `performance` (marcas, medidas y sus entradas,
//! `performance.timing`), `PerformanceObserver` y las entradas de navegacion y de recursos
//! (Resource Timing).
//!
//! Interno de rsm-webapi: el nucleo lo llama por sus enganches (`areas`) y la fachada lo registra.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
#![allow(clippy::too_many_arguments)]

// Modulos del nucleo con sus rutas de siempre (`crate::cx`...).
use rsm_webapi_core::{bind, classes, cx, eventloop, events, exc, obj};

#[doc(hidden)]
pub mod observer;
#[doc(hidden)]
pub mod resource;
#[doc(hidden)]
pub mod timeline;
