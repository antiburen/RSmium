//! WebCrypto para scripts: `crypto.subtle` y `CryptoKey` sobre `rsm-crypto`.
//!
//! Interno de rsm-webapi: el nucleo lo llama por sus enganches (`areas`) y la fachada lo registra.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
#![allow(clippy::type_complexity, clippy::too_many_arguments)]

// Modulos del nucleo con sus rutas de siempre (`crate::cx`...).
use rsm_webapi_core::{bind, cx, exc, obj, page};

#[doc(hidden)]
pub mod jobs;
#[doc(hidden)]
pub mod subtle;
