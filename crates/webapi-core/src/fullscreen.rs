//! Lo del nucleo sobre la pantalla completa: el estado del documento, que consultan el estilo
//! (`:fullscreen`) y el bucle de eventos. La API (`requestFullscreen` y compania) es de
//! `rsm-webapi-fullscreen`, a la que el nucleo llama por sus enganches (ver `areas`).

use rsm_dom::NodeId;
use rsm_js::Rooted;

/// Estado de pantalla completa del documento.
#[derive(Default)]
#[doc(hidden)] // para rsm-webapi-fullscreen
pub struct FullscreenState {
    /// Elementos a pantalla completa, en orden de entrada.
    pub stack: Vec<NodeId>,
    /// Peticiones que esperan al navegador: (numero, elemento, promesa).
    pub requests: Vec<(u32, NodeId, Option<Rooted>)>,
    /// Salidas del ultimo elemento que esperan al navegador: (numero, promesa).
    pub exits: Vec<(u32, Option<Rooted>)>,
    /// Eventos por disparar: (es de error, elemento).
    pub events: Vec<(bool, NodeId)>,
    /// Promesas que se cumplen en el siguiente fotograma, antes que los eventos: el tamano nuevo
    /// de la ventana llega despues de la respuesta.
    pub done: Vec<Rooted>,
    /// Se quito del documento el ultimo elemento: antes del evento salen tambien los demas.
    pub collapse: bool,
    pub next: u32,
}

impl FullscreenState {
    pub fn contains(&self, n: NodeId) -> bool {
        self.stack.contains(&n)
    }
    pub fn has_events(&self) -> bool {
        !self.events.is_empty() || !self.done.is_empty()
    }
    pub fn number(&mut self) -> u32 {
        self.next = self.next.wrapping_add(1).max(1);
        self.next
    }
}
