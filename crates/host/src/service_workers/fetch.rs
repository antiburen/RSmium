//! El punto por el que pasa lo que piden los documentos y las navegaciones antes de salir a la red:
//! aqui se decide quien responde. De momento, siempre la red.

use crate::host::Processes;
use rsm_net::{Client, Fetch, Request};
use rsm_protocol::PageId;

/// Quien pide: de ello depende que service worker puede responder y el cupo de hilos de red.
#[derive(Debug, Clone, Copy)]
pub enum Asker {
    /// Un documento de la pestana `top`, o un worker suyo: un subrecurso.
    Subresource { top: PageId },
    /// Un marco de la pestana `top` que navega.
    Frame { top: PageId },
    /// Una pestana que navega.
    Tab,
}

impl Processes {
    /// La respuesta a `request`, que llega como la de la red venga de donde venga. `client`: la red
    /// del perfil de quien pide.
    pub fn fetch_as(&mut self, asker: Asker, client: &Client, request: Request) -> Fetch {
        match asker {
            Asker::Subresource { top } | Asker::Frame { top } => client.fetch_for(u64::from(top), request),
            Asker::Tab => client.fetch(request),
        }
    }
}
