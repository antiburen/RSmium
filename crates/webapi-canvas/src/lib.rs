//! Lienzo 2D para scripts: `CanvasRenderingContext2D`, `OffscreenCanvasRenderingContext2D`,
//! `Path2D`, gradientes, patrones, `TextMetrics`, los constructores de `ImageData`,
//! `ImageBitmap` y `OffscreenCanvas`, `createImageBitmap` y los metodos de `HTMLCanvasElement`.
//! Las superficies de pixeles, que comparten WebGL y los workers, son del nucleo
//! (`rsm_webapi_core::canvas`).
//!
//! Interno de rsm-webapi: el nucleo lo llama por sus enganches (`areas`) y la fachada lo registra.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
#![allow(clippy::type_complexity, clippy::too_many_arguments)]

// Modulos del nucleo con sus rutas de siempre (`crate::cx`...).
use rsm_webapi_core::{areas, bind, canvas, canvas_style, custom, cx, data, element, eventloop, events, exc, obj, window_api, worker};
use rsm_webapi_host::{canvas_api, canvas_path};

#[doc(hidden)]
pub mod canvas2d;
mod style;
