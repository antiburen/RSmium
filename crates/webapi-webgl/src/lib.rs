//! WebGL 1 y 2 para scripts: `WebGLRenderingContext`, `WebGL2RenderingContext`, sus objetos y
//! extensiones, validados con el estado de GL de `rsm-webgl` y enviados al integrador.
//!
//! Interno de rsm-webapi: el nucleo lo llama por sus enganches (`areas`) y la fachada lo registra.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
#![allow(clippy::type_complexity, clippy::too_many_arguments)]

// Modulos del nucleo con sus rutas de siempre (`crate::cx`...).
use rsm_webapi_core::{Bitmap, bind, canvas, canvas_style, classes, cx, eventloop, events, exc, obj};
use rsm_webapi_host::gl_backend;

#[doc(hidden)]
pub mod webgl;
