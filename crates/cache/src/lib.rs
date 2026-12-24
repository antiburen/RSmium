//! Cache Storage del navegador (`caches`, `Cache`): caches por particion de almacenamiento (sitio
//! superior y origen, que fija el navegador), consultas con `Vary`, lotes atomicos, cuotas y el
//! relleno de las respuestas opacas.
//!
//! Todo lo que llega del renderer es hostil: los mensajes se leen con `rsm-cache-wire`, que valida
//! formas y limites, y aqui se comprueba que cada manejador es del cliente y de la particion que
//! lo usan; lo que no cuadra es una [`Violation`] y el navegador expulsa al renderer.
//!
//! De una respuesta opaca, el estado, las cabeceras y el cuerpo los pone el navegador (ver
//! [`Bodies`]) y no vuelven al renderer. A su tamano en la cuota se le suma un relleno en
//! `[0, PADDING_RANGE)`, fijado al guardarla a partir de una clave de la particion, para que no
//! revele el tamano real de un recurso de otro origen.
//!
//! En el perfil normal todo va a disco ([`DiskStore`]): una carpeta por particion con su indice y un
//! archivo por cuerpo, sellados con el `Cipher` del perfil (DPAPI). Las particiones se cargan al
//! usarse y se descargan las menos usadas por encima de un presupuesto de memoria.
//!
//! La cuota es por sitio (dominio registrable, como Chrome) y se comparte con IndexedDB; al llegar a
//! la total se desalojan las particiones menos usadas que no esten abiertas.
#![doc(test(attr(forbid(unsafe_code))))]
#![forbid(unsafe_code)]

mod bodies;
mod engine;
pub mod hub;
mod persist;
mod query;
mod store;

pub use bodies::{Bodies, Held, MAX_OPAQUE, Opaque};
pub use engine::{
    Embedder, Engine, Entry, INDEX_DECODE_BUDGET, MAX_CACHES, MAX_ENTRIES, MAX_HANDLES, MAX_INDEX_BYTES, MAX_PART_ENTRIES, MAX_RAM_BODIES, MAX_RAM_BODIES_SITE,
    MAX_REPLY_BYTES, MEMORY_BUDGET, MIN_TOTAL, OtherUsage, PADDING_RANGE, Progress, Quota, TURN_STEPS, UsageSink, Violation, quota_for_disk, site_of,
};
pub use query::{MAX_VARY, matches, vary_star};
pub use store::{DiskStore, Store};

#[cfg(test)]
mod tests;
