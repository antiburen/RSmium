//! Web Audio para scripts: `AudioContext`, `OfflineAudioContext`, los nodos, `AudioParam` y
//! `AudioBuffer`. La API (las interfaces y sus comprobaciones) esta en JavaScript (`audio.js`);
//! el proceso de la senal lo hace `rsm-webaudio` por las primitivas de `audio.rs`; los contextos en
//! tiempo real se calculan en un hilo de audio (`live.rs`).
//!
//! Interno de rsm-webapi: el nucleo lo instala por su enganche (`areas`), solo en ventanas.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

// Modulos del nucleo con sus rutas de siempre (`crate::cx`...).
use rsm_webapi_core::{bind, cx, events, exc};
// Y de rsm-webapi-host.
use rsm_webapi_host::host;

#[doc(hidden)]
pub mod audio;
mod decode;
mod live;
mod script;
mod stream;

#[doc(hidden)] // interno de rsm-webapi
pub use audio::{install, running};
#[doc(hidden)] // interno de rsm-webapi
pub use script::{pump, ready};
#[doc(hidden)] // interno de rsm-webapi
pub use stream::play;
