//! Lo que el nucleo guarda de `WebSocket`, en sus objetos y en la pagina. La interfaz (y
//! `EventSource`) esta en `rsm-webapi-ws`, a la que el nucleo llama por sus enganches (ver `areas`).

use crate::host::WsId;
use rsm_js::Rooted;
use std::collections::HashMap;

#[doc(hidden)] // interno de rsm-webapi
pub struct WsData {
    pub id: Option<WsId>,
    pub url: String,
    pub origin: String,
    /// 0 CONNECTING, 1 OPEN, 2 CLOSING, 3 CLOSED.
    pub ready: u8,
    pub protocol: String,
    pub extensions: String,
    pub blob: bool,
    pub buffered: usize,
}

#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct WsState {
    /// Conexiones con su objeto, enraizado mientras no hayan acabado.
    pub socks: HashMap<WsId, Rooted>,
}
