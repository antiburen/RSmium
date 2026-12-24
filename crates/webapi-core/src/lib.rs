//! Nucleo de la API web de RSmium: DOM, eventos, bucle de eventos, CSSOM, formularios, red,
//! almacenamiento, superficies del lienzo, workers y la instalacion del global. Las areas separables
//! (WebGL, lienzo 2D, IndexedDB, medios y MSE, WebCrypto) viven en sus crates y se enganchan por `areas`.
//!
//! Interno de rsm-webapi: los integradores usan la fachada `rsm-webapi`, que reexporta lo publico.
// Los de rsm-webapi, mas `len_without_is_empty`: salta porque lo interno ya no es `pub(crate)`.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
#![allow(clippy::type_complexity, clippy::too_many_arguments, clippy::len_without_is_empty)]

// Modulos de rsm-webapi-host con sus rutas de siempre (`crate::host`...).
use rsm_webapi_host::{canvas_api, canvas_path, gl_backend, host};

#[doc(hidden)]
pub mod agent;
#[doc(hidden)]
pub mod areas;
#[doc(hidden)]
pub mod attrs;
#[doc(hidden)]
pub mod bind;
#[doc(hidden)]
pub mod blank;
#[doc(hidden)]
pub mod canvas;
#[doc(hidden)]
pub mod canvas_style;
#[doc(hidden)]
pub mod classes;
#[doc(hidden)]
pub mod collections;
#[doc(hidden)]
pub mod csp;
#[doc(hidden)]
pub mod custom;
#[doc(hidden)]
pub mod cx;
#[doc(hidden)]
pub mod data;
#[doc(hidden)]
pub mod deferred;
#[doc(hidden)]
pub mod document;
#[doc(hidden)]
pub mod domcore;
#[doc(hidden)]
pub mod element;
#[doc(hidden)]
pub mod elements;
#[doc(hidden)]
pub mod eventloop;
#[doc(hidden)]
pub mod events;
#[doc(hidden)]
pub mod exc;
#[doc(hidden)]
pub mod extras;
#[doc(hidden)]
pub mod fetchobj;
#[doc(hidden)]
pub mod files;
#[doc(hidden)]
pub mod focus;
#[doc(hidden)]
pub mod forms;
#[doc(hidden)]
pub mod frames;
#[doc(hidden)] // interno de rsm-webapi
pub mod fullscreen;
#[doc(hidden)]
pub mod geometry;
#[doc(hidden)]
pub mod global;
mod holds;
mod inner_text;
#[doc(hidden)]
pub mod input;
#[doc(hidden)]
pub mod insertion;
pub mod limits;
#[doc(hidden)]
#[doc(hidden)]
pub mod message;
#[doc(hidden)]
pub mod modules;
#[doc(hidden)]
pub mod mutation;
mod named;
#[doc(hidden)]
pub mod net;
#[doc(hidden)]
pub mod node;
#[doc(hidden)]
pub mod obj;
#[doc(hidden)]
pub mod observers;
mod origin_api;
#[doc(hidden)]
pub mod page;
#[doc(hidden)] // interno de rsm-webapi
pub mod pointerlock;
#[doc(hidden)]
pub mod popover;
#[doc(hidden)]
pub mod range;
#[doc(hidden)]
pub mod scripts;
#[doc(hidden)]
pub mod shadow;
#[doc(hidden)]
pub mod state;
#[doc(hidden)]
pub mod transplant;
#[doc(hidden)]
pub mod websocket;
#[doc(hidden)]
pub mod window_api;
#[doc(hidden)]
pub mod worker;

pub use canvas::{MAX_CANVAS_BYTES, MAX_CANVAS_SIDE};
pub use canvas_api::*;
pub use canvas_path::MAX_PATH_POINTS;
pub use csp::Policy as CspPolicy;
pub use custom::candidate_scans;
pub use cx::DocSlot as Tree;
pub use forms::ControlState;
pub use frames::frame_key;
pub use gl_backend::{GlPixelFormat, GlPixels, RemoteGl, WebGlBackend};
pub use global::WindowOptions;
pub use host::*;
pub use input::{Modifiers, MouseData, TrustedEvent};
pub use message::{MAX_MESSAGE_PORTS, validate as validate_message};
pub use scripts::ScriptOutcome;
pub use window_api::{HARDWARE_CONCURRENCY, USER_AGENT, WINDOW_CHROME_DEFAULT, approximated_device_memory, set_identity, set_physical_memory_mb, user_agent};
pub use worker::PageBudget;
pub use worker::{MAX_WORKERS, WORKER_HEAP_BYTES, WORKERS_TOTAL_HEAP_BYTES};
