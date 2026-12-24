//! `MessagePort` en los mensajes entre un documento y su service worker. El mensaje puede
//! esperar a que el hilo arranque, asi que al enviarlo aun no se sabe a que pagina van sus
//! puertos: el navegador los aparta (el mensaje se queda con un resguardo), guarda lo que se les
//! mande entretanto y los enruta al entregarlo.

use crate::delivery::Credit;
use crate::host::Processes;
use rsm_idb::Client;
use rsm_idb::tlv::Item;
use rsm_protocol::{Bytes, DocumentId, PageId, ToRenderer};
use rsm_sw::op;
use std::collections::VecDeque;

/// Mensajes con puertos esperando a la vez; el mas antiguo sobra.
const MAX_PARKED: usize = 256;
/// Mensajes que se guardan para los puertos de uno.
const MAX_HELD: usize = 256;

/// Lo que se mando a un puerto apartado.
pub(crate) struct Held {
    /// El proceso que lo mando, que no recupera su sitio en la ventana mientras espera.
    pub sender: u32,
    pub port: u64,
    pub data: Bytes,
    pub ports: Vec<(u64, u64)>,
    pub credit: Option<Credit>,
}

/// Los puertos de un mensaje sin entregar, en los identificadores de quien lo mando.
struct Parked {
    ticket: u64,
    from: PageId,
    doc: DocumentId,
    ports: Vec<(u64, u64)>,
    held: Vec<Held>,
}

#[derive(Default)]
pub(crate) struct ParkedPorts {
    list: VecDeque<Parked>,
    next: u64,
}

impl ParkedPorts {
    fn add(&mut self, from: PageId, doc: DocumentId, ports: Vec<(u64, u64)>) -> u64 {
        self.next += 1;
        if self.list.len() >= MAX_PARKED {
            self.list.pop_front();
        }
        self.list.push_back(Parked { ticket: self.next, from, doc, ports, held: Vec::new() });
        self.next
    }

    fn of(&self, from: PageId, doc: DocumentId, port: u64) -> Option<usize> {
        self.list.iter().position(|p| p.from == from && p.doc == doc && p.ports.iter().any(|x| x.0 == port))
    }

    /// El documento `doc` de `from` dio `port` en un mensaje que aun espera.
    pub(crate) fn holds(&self, from: PageId, doc: DocumentId, port: u64) -> bool {
        self.of(from, doc, port).is_some()
    }

    /// Guarda `message`, del documento `doc` de `from`, hasta que su puerto llegue.
    pub(crate) fn hold(&mut self, from: PageId, doc: DocumentId, message: Held) {
        if let Some(p) = self.of(from, doc, message.port).and_then(|i| self.list.get_mut(i))
            && p.held.len() < MAX_HELD
        {
            p.held.push(message);
        }
    }

    fn take(&mut self, ticket: u64) -> Option<Parked> {
        let at = self.list.iter().position(|p| p.ticket == ticket)?;
        self.list.remove(at)
    }
}

/// El resguardo que un mensaje del registro lleva en lugar de sus puertos, y donde.
fn ticket_of(l: &[Item]) -> Option<(usize, u64)> {
    let at = match l.first().and_then(Item::u32)? {
        op::MESSAGE => 3,
        op::DISPATCH if l.get(2).and_then(op::text).as_deref() == Some("message") => 5,
        _ => return None,
    };
    let Item::Bytes(b) = l.get(at)? else { return None };
    Some((at, u64::from_le_bytes(b.as_slice().try_into().ok()?)))
}

impl Processes {
    /// Un `POST` o `CLIENT_POST` con puertos: se quedan aqui y sigue con su resguardo. Los demas
    /// pasan como estan. `None`: mal formado.
    pub(super) fn sw_park_ports(&mut self, page: PageId, doc: DocumentId, it: Item) -> Option<Item> {
        match it {
            Item::List(mut l) if l.len() == 4 && matches!(l.first().and_then(Item::u32), Some(op::POST | op::CLIENT_POST)) => {
                let (Item::Bytes(data), Item::Bytes(ports)) = (&l[2], &l[3]) else { return None };
                let ports = op::ports_of(ports)?;
                if !rsm_webapi::validate_message(data, ports.len()) {
                    return None;
                }
                let ticket = self.sw.parked_ports.add(page, doc, ports);
                l[3] = Item::Bytes(ticket.to_le_bytes().to_vec());
                Some(Item::List(l))
            }
            it => Some(it),
        }
    }

    /// Entrega lo que el registro manda a un cliente. Si trae puertos apartados, pasan a ser
    /// suyos: se le avisan antes, y despues le llega lo que se guardo para ellos.
    pub(super) fn sw_send_action(&mut self, to: Client, it: Item) {
        let Item::List(mut l) = it else { return self.sw_deliver(to, &it) };
        let Some((at, ticket)) = ticket_of(&l) else { return self.sw_deliver(to, &Item::List(l)) };
        let parked = self.sw.parked_ports.take(ticket);
        if self.pages.get(&to.page).is_none_or(|p| p.doc != to.doc || p.host != to.host) {
            return;
        }
        let pairs = parked.as_ref().and_then(|p| self.ports.translate(p.from, to.page, &p.ports)).unwrap_or_default();
        l[at] = Item::Bytes(op::ports_bytes(&pairs));
        if !pairs.is_empty() {
            self.send_page(to.page, ToRenderer::PortsArrive { page: to.page, doc: to.doc, ctx: to.ctx, ports: pairs.clone() });
        }
        self.sw_deliver(to, &Item::List(l));
        let Some(parked) = parked else { return };
        for h in parked.held {
            let route = self.port_route(parked.from, h.port, &h.ports);
            self.send_route(h.sender, route, h.data, h.credit);
        }
        // Quien los mando ya no esta: lo que se les escriba no va a ninguna parte.
        if self.pages.get(&parked.from).is_none_or(|p| p.doc != parked.doc) {
            for &(_, peer) in &pairs {
                self.ports.close(to.page, peer);
            }
        }
    }
}
