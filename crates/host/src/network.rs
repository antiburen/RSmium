//! Red del navegador: intermediario de las peticiones de los renderers, WebSocket y la politica
//! de scripts y permisos por sitio.

pub mod broker;
pub mod scripts;
pub(crate) mod sockets;
