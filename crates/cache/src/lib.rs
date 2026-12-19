//! Cache Storage del navegador (`caches`, `Cache`): caches por particion de almacenamiento (sitio
//! superior y origen, que fija el navegador), consultas con `Vary`, lotes atomicos, cuotas y el
//! relleno de las respuestas opacas.
//!
//! Todo lo que llega del renderer es hostil: los mensajes se leen con `rsm-cache-wire`, que valida
//! formas y limites, y aqui se comprueba que cada manejador es del cliente y de la particion que
//! lo usan; lo que no cuadra es una [`Violation`] y el navegador expulsa al renderer.
//!
//! El cuerpo de una respuesta opaca nunca se guarda ni vuelve al renderer: solo cuenta su relleno
//! (determinista por URL y particion, en `[0, PADDING_RANGE)`), para que la cuota no revele el
//! tamano real de un recurso de otro origen.
#![forbid(unsafe_code)]

mod engine;
mod query;

pub use engine::{Engine, Entry, MAX_CACHES, MAX_ENTRIES, MAX_HANDLES, MAX_REPLY_BYTES, OtherUsage, PADDING_RANGE, Quota, Violation};
pub use query::{matches, vary_star};

#[cfg(test)]
mod tests;
