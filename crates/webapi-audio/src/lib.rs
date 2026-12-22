//! Web Audio para scripts: `AudioContext`, `OfflineAudioContext`, los nodos, `AudioParam` y
//! `AudioBuffer`. La API (las interfaces y sus comprobaciones) esta en JavaScript (`audio.js`);
//! el proceso de la senal lo hace `rsm-webaudio` por las primitivas de `audio.rs`.
//!
//! Interno de rsm-webapi: el nucleo lo instala por su enganche (`areas`), solo en ventanas.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

// Modulos del nucleo con sus rutas de siempre (`crate::cx`...).
use rsm_webapi_core::{bind, cx, eventloop, events, exc};
// Y de rsm-webapi-host.
use rsm_webapi_host::host;

#[doc(hidden)]
pub mod audio;
mod decode;

#[doc(hidden)] // interno de rsm-webapi
pub use audio::install;
