//! Broker del navegador: orquestacion de los renderers y de los procesos de medios y de GPU,
//! intermediario de red, marcos, puertos, sockets e IndexedDB del navegador. Ver [`host`].
//!
//! Nunca enlaza el renderer ni el motor de paginas (`prohibido rsm-host` en `pruebas/capas.txt`).
//! `rsmium` lo reexporta como `rsmium::host`, `rsmium::idb` y `rsmium::inbox`. [`netlog`]: registro de red
//! de diagnostico del modo de prueba.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

// Modulos de otros crates con sus rutas de siempre (`crate::media`...).
use rsm_cache::hub as cache;
use rsm_coord as coord;
pub use rsm_host_base::inbox;
use rsm_host_base::{hang, startup};
use rsm_mediaproc::media;
use rsm_profile::storage;
use rsm_strings as strings;

mod csp;
mod delivery;
pub mod embed;
pub mod frame_forms;
mod frames;
mod graphics;
pub mod host;
pub mod idb;
mod keepalive;
pub mod netlog;
mod network;
pub mod page_events;
mod playback;
mod service_workers;
mod shared_workers;
pub mod timing;
mod uploads;
mod windows;
