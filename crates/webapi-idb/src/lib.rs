//! IndexedDB para scripts: la API en JavaScript (`idb.js`) y su enlace con el motor de
//! almacenamiento del navegador por mensajes.
//!
//! Interno de rsm-webapi: el nucleo lo llama por sus enganches (`areas`) y la fachada lo registra.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
#![allow(clippy::type_complexity, clippy::too_many_arguments)]

// Modulos del nucleo con sus rutas de siempre (`crate::cx`...).
use rsm_webapi_core::{bind, blank, cx, eventloop, events, exc, limits, message, worker};
use rsm_webapi_host::host;

#[doc(hidden)]
pub mod idb;
