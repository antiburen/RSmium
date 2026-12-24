//! Service workers del lado del navegador, sin E/S.
//!
//! - [`registry`]: los registros de un perfil, sus colas de trabajos (registrar, actualizar,
//!   quitar), la instalacion y la activacion con sus eventos, la vida de cada version (arranque,
//!   plazos de Chrome y parada por inactividad) y sus clientes (controlador, `claim`, `matchAll`
//!   y mensajes). Recibe los mensajes de los clientes y lo que el navegador descargo, y devuelve
//!   lo que hay que hacer ([`registry::Action`]).
//! - [`op`]: codigos y forma de los mensajes, que viajan por la corriente de almacenamiento de
//!   cada documento o worker ([`rsm_idb::tlv`], la de IndexedDB y la Cache API).
//! - [`rules`]: las reglas del estandar que no dependen del estado (URL de script y de ambito,
//!   tipo MIME, `Service-Worker-Allowed`, busqueda del registro de una URL).
//!
//! Todo lo que llega del renderer se trata como hostil: forma y tamanos los valida [`op::check`];
//! la particion, el origen, la URL del cliente y si es un contexto seguro los pone el navegador.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod answer;
pub mod credits;
pub mod op;
pub mod registry;
pub mod rules;

pub use registry::{
    Action, Caller, ClientInfo, ClientKind, Fetched, FrameKind, Key, RegId, Registry, Room, Script, ScriptAnswer, State, Timeouts, VerId, ViaCache,
};

#[cfg(test)]
mod tests;
