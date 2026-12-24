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
use rsm_host_base::hang;
pub use rsm_host_base::inbox;
use rsm_profile::storage;
use rsm_strings as strings;

mod capture_streams;
/// Las extensiones que admite el atributo `accept`, para el filtro del selector.
pub use rsm_files::extensions as accepted_extensions;
mod csp;
mod delivery;
mod devices;
pub mod embed;
mod files;
pub mod frame_forms;
mod frames;
mod graphics;
pub mod host;
pub mod idb;
mod keepalive;
pub use rsm_net::netlog;
mod network;
pub mod page_events;
mod service_workers;
mod shared_workers;
mod storage_events;
pub mod timing;
mod uploads;
mod windows;
