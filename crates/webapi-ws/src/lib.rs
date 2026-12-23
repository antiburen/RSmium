//! `WebSocket` y `EventSource` para scripts. El nucleo llama a este crate por sus enganches (ver
//! `rsm_webapi_core::areas`); los datos de cada conexion se quedan en el nucleo.

#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

mod eventsource;
mod websocket;

pub use eventsource::install as eventsource_install;
pub use websocket::{on_notice, register};
