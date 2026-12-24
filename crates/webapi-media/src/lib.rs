//! Elementos multimedia para scripts: `HTMLMediaElement`, pistas de texto, `TimeRanges`,
//! `MediaError`, Media Source Extensions y `navigator.mediaCapabilities`.
//!
//! Interno de rsm-webapi: el nucleo lo llama por sus enganches (`areas`) y la fachada lo registra.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
#![allow(clippy::type_complexity, clippy::too_many_arguments)]

// Modulos del nucleo con sus rutas de siempre (`crate::cx`...).
use rsm_webapi_core::{areas, bind, csp, cx, domcore, element, eventloop, events, exc, obj, page, worker};
use rsm_webapi_host::host;

#[doc(hidden)]
pub mod capabilities;
#[doc(hidden)]
pub mod media;
#[doc(hidden)]
pub mod mse;
mod mse_parse;
mod pace;
#[doc(hidden)]
pub mod pip;
#[doc(hidden)]
pub mod remote;
#[doc(hidden)]
pub mod session;
#[doc(hidden)]
pub mod stream;
#[doc(hidden)]
pub mod texttracks;
