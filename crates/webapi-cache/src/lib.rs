//! Cache Storage para scripts: la API en JavaScript (`cache.js`) y su enlace con el motor del
//! navegador (`rsm-cache`) por mensajes en el formato de `rsm-cache-wire`.
//!
//! Interno de rsm-webapi: el nucleo lo llama por sus enganches (`areas`) y la fachada lo registra.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

// Modulos del nucleo con sus rutas de siempre (`crate::cx`...).
use rsm_webapi_core::{areas, bind, blank, cx, eventloop, events, exc, limits, net, obj, page};
use rsm_webapi_host::host;

mod cache;
mod fetchobj;

pub use cache::{after_task, busy, install, receive, relay_down, relay_gone, relay_up, set_in_flight_limit_for_tests};
