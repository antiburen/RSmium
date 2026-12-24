//! Service workers para scripts: la API en JavaScript (`sw.js`), la de las ventanas y la de su
//! hilo, y su enlace con el registro del navegador (`rsm-sw`) por mensajes de `rsm_sw::op`.
//!
//! Interno de rsm-webapi: el nucleo lo llama por sus enganches (`areas`) y la fachada lo registra.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

// Modulos del nucleo con sus rutas de siempre (`crate::cx`...).
use rsm_webapi_core::{bind, cx, eventloop, events, fetchobj, net, page};

mod sw;

pub use sw::{evaluated, exited, install, receive, scope};
