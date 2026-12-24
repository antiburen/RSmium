//! `MessagePort` en los mensajes entre un documento y su service worker. El mensaje puede
//! esperar a que el hilo arranque, asi que al enviarlo aun no se sabe a que pagina van sus
//! puertos: el navegador los aparta (el mensaje se queda con un resguardo), guarda lo que se les
//! mande entretanto y los enruta al entregarlo. Lo apartado dura lo que dure su mensaje en el
//! registro: si este lo descarta, por lo que sea, se suelta.

use crate::delivery::Credit;
use crate::host::Processes;
use rsm_idb::Client;
use rsm_idb::tlv::Item;
use rsm_protocol::{Bytes, DocumentId, PageId, ToRenderer};
use rsm_sw::{Key, op};
use std::collections::HashSet;

/// Mensajes con puertos esperando a la vez de una particion y origen (los de incognito, aparte),
/// de una particion y en total. Al que llega a su tope se le rechaza el nuevo: nadie echa lo de
/// otro, ni un sitio solo llena el total.
const MAX_PARKED: [usize; 3] = [256, 512, 2048];
/// Bytes guardados para sus puertos, en los mismos tres niveles. En el que no hay ninguno cabe un
/// mensaje de cualquier tamano.
const MAX_HELD_BYTES: [usize; 3] = [64 << 20, 128 << 20, 512 << 20];
/// Mensajes que se guardan para los puertos de uno.
const MAX_HELD: usize = 256;
/// Una pagina que no existe (se numeran desde 1): por ella pasan los puertos de un documento que
/// se fue antes de que su mensaje llegara.
const NOBODY: PageId = 0;

/// De quien es un mensaje: `true`, de incognito.
type Owner = (bool, Key);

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
    owner: Owner,
    from: PageId,
    doc: DocumentId,
    ports: Vec<(u64, u64)>,
    held: Vec<Held>,
    /// Bytes de `held`.
    bytes: usize,
}

#[derive(Default)]
pub(crate) struct ParkedPorts {
    list: Vec<Parked>,
    next: u64,
}

impl ParkedPorts {
    /// Lo que suma `weigh` en la particion y origen de `owner`, en su particion y en todo.
    fn used(&self, owner: &Owner, weigh: impl Fn(&Parked) -> usize) -> [usize; 3] {
        let mut used = [0; 3];
        for p in &self.list {
            let n = weigh(p);
            let site = p.owner.0 == owner.0 && p.owner.1.0 == owner.1.0;
            if site && p.owner.1.1 == owner.1.1 {
                used[0] += n;
            }
            if site {
                used[1] += n;
            }
            used[2] += n;
        }
        used
    }

    /// El resguardo de `ports`; `None` si `owner` no tiene sitio.
    fn add(&mut self, owner: Owner, from: PageId, doc: DocumentId, ports: Vec<(u64, u64)>) -> Option<u64> {
        if self.used(&owner, |_| 1).iter().zip(MAX_PARKED).any(|(&used, most)| used >= most) {
            return None;
        }
        self.next += 1;
        self.list.push(Parked { ticket: self.next, owner, from, doc, ports, held: Vec::new(), bytes: 0 });
        Some(self.next)
    }

    fn of(&self, from: PageId, doc: DocumentId, port: u64) -> Option<usize> {
        self.list.iter().position(|p| p.from == from && p.doc == doc && p.ports.iter().any(|x| x.0 == port))
    }

    /// El documento `doc` de `from` dio `port` en un mensaje que aun espera.
    pub(crate) fn holds(&self, from: PageId, doc: DocumentId, port: u64) -> bool {
        self.of(from, doc, port).is_some()
    }

    /// Guarda `message`, del documento `doc` de `from`, hasta que su puerto llegue; si ya no
    /// cabe, se pierde. Devuelve el mensaje si su puerto ya no esta apartado.
    pub(crate) fn hold(&mut self, from: PageId, doc: DocumentId, message: Held) -> Option<Held> {
        let Some(at) = self.of(from, doc, message.port) else { return Some(message) };
        let owner = self.list.get(at).filter(|p| p.held.len() < MAX_HELD).map(|p| p.owner.clone())?;
        let len = message.data.0.len();
        let fits = self.used(&owner, |p| p.bytes).iter().zip(MAX_HELD_BYTES).all(|(&used, most)| used == 0 || used + len <= most);
        if let Some(p) = self.list.get_mut(at).filter(|_| fits) {
            p.bytes += len;
            p.held.push(message);
        }
        None
    }

    fn take(&mut self, ticket: u64) -> Option<Parked> {
        let at = self.list.iter().position(|p| p.ticket == ticket)?;
        Some(self.list.remove(at))
    }

    /// Saca los de resguardos que no estan en `alive`.
    fn take_dead(&mut self, alive: &HashSet<u64>) -> Vec<Parked> {
        self.list.extract_if(.., |p| !alive.contains(&p.ticket)).collect()
    }

    /// Lo guardado de los documentos que cumplen `gone` deja de ocupar la ventana de su proceso.
    fn release_window(&mut self, gone: impl Fn(PageId, DocumentId) -> bool) {
        for p in self.list.iter_mut().filter(|p| gone(p.from, p.doc)) {
            for h in &mut p.held {
                h.credit = None;
            }
        }
    }
}

/// El resguardo que lleva el elemento de puertos de un mensaje del registro.
fn ticket(ports: &Item) -> Option<u64> {
    let Item::Bytes(b) = ports else { return None };
    Some(u64::from_le_bytes(b.as_slice().try_into().ok()?))
}

/// El resguardo que un mensaje del registro lleva en lugar de sus puertos, y donde.
fn ticket_of(l: &[Item]) -> Option<(usize, u64)> {
    let at = match l.first().and_then(Item::u32)? {
        op::MESSAGE => 3,
        op::DISPATCH if l.get(2).and_then(op::text).as_deref() == Some("message") => 5,
        _ => return None,
    };
    Some((at, ticket(l.get(at)?)?))
}

/// Como sigue un mensaje de un documento despues de apartar sus puertos.
pub(super) enum Parking {
    Send(Item),
    /// Sin sitio para sus puertos: no llega, como lo que no cabe en la cola del registro.
    Full,
    Malformed,
}

impl Processes {
    /// Mensajes guardados para puertos que esperan (diagnostico y pruebas).
    pub fn service_worker_held_messages(&self) -> usize {
        self.sw.parked_ports.list.iter().map(|p| p.held.len()).sum()
    }

    /// Un `POST` o `CLIENT_POST` con puertos: se quedan aqui y sigue con su resguardo. Los demas
    /// pasan como estan.
    pub(super) fn sw_park_ports(&mut self, page: PageId, doc: DocumentId, incognito: bool, key: &Key, it: Item) -> Parking {
        match it {
            Item::List(mut l) if l.len() == 4 && matches!(l.first().and_then(Item::u32), Some(op::POST | op::CLIENT_POST)) => {
                let (Item::Bytes(data), Item::Bytes(ports)) = (&l[2], &l[3]) else { return Parking::Malformed };
                let Some(ports) = op::ports_of(ports).filter(|p| rsm_webapi::validate_message(data, p.len())) else { return Parking::Malformed };
                let Some(ticket) = self.sw.parked_ports.add((incognito, key.clone()), page, doc, ports.clone()) else {
                    for (_, peer) in ports {
                        self.ports.close(page, peer);
                    }
                    return Parking::Full;
                };
                l[3] = Item::Bytes(ticket.to_le_bytes().to_vec());
                Parking::Send(Item::List(l))
            }
            it => Parking::Send(it),
        }
    }

    /// El documento `doc` de `page` es el que esta.
    fn sw_current(&self, page: PageId, doc: DocumentId) -> bool {
        self.pages.get(&page).is_some_and(|p| p.doc == doc)
    }

    /// Un mensaje apartado muere: los otros extremos de sus puertos, y de los que se mandaron por
    /// ellos, se cierran como cuando muere un puerto.
    fn sw_drop_parked(&mut self, p: Parked) {
        // Con otro documento, los identificadores ya son de otros puertos.
        if self.sw_current(p.from, p.doc) {
            for &(_, peer) in p.ports.iter().chain(p.held.iter().flat_map(|h| &h.ports)) {
                self.ports.close(p.from, peer);
            }
        }
    }

    /// Suelta lo apartado para mensajes que el registro ya no va a entregar. Se mira lo que el
    /// registro aun tiene, no los caminos por los que descarta.
    pub(super) fn sw_sweep_ports(&mut self) {
        if self.sw.parked_ports.list.is_empty() {
            return;
        }
        let mut alive = HashSet::new();
        for p in self.sw.profiles.iter().flatten() {
            // Lo que esta por salir aun puede llevar un resguardo.
            if p.reg.has_actions() {
                return;
            }
            alive.extend(p.reg.waiting_ports().filter_map(ticket));
        }
        for dead in self.sw.parked_ports.take_dead(&alive) {
            self.sw_drop_parked(dead);
        }
        // Quien los mando ya no esta: lo guardado sigue esperando, pero no a costa de la ventana
        // de su proceso, que puede tener ya otro documento.
        let pages = &self.pages;
        self.sw.parked_ports.release_window(|from, doc| pages.get(&from).is_none_or(|p| p.doc != doc));
    }

    /// Entrega lo que el registro manda a un cliente. Si trae puertos apartados, pasan a ser
    /// suyos: se le avisan antes, y despues le llega lo que se guardo para ellos.
    pub(super) fn sw_send_action(&mut self, to: Client, it: Item) {
        let Item::List(mut l) = it else { return self.sw_deliver(to, &it) };
        let Some((at, ticket)) = ticket_of(&l) else { return self.sw_deliver(to, &Item::List(l)) };
        let parked = self.sw.parked_ports.take(ticket);
        if self.pages.get(&to.page).is_none_or(|p| p.doc != to.doc || p.host != to.host) {
            if let Some(p) = parked {
                self.sw_drop_parked(p);
            }
            return;
        }
        // Si quien los mando ya no esta, sus identificadores pueden ser ya de otros puertos: los
        // suyos y lo guardado pasan por `NOBODY`.
        let gone = parked.as_ref().is_some_and(|p| !self.sw_current(p.from, p.doc));
        let from = parked.as_ref().filter(|_| !gone).map_or(NOBODY, |p| p.from);
        let pairs = parked.as_ref().and_then(|p| self.ports.translate(from, to.page, &p.ports)).unwrap_or_default();
        l[at] = Item::Bytes(op::ports_bytes(&pairs));
        if !pairs.is_empty() {
            self.send_page(to.page, ToRenderer::PortsArrive { page: to.page, doc: to.doc, ctx: to.ctx, ports: pairs.clone() });
        }
        self.sw_deliver(to, &Item::List(l));
        let Some(parked) = parked else { return };
        for h in parked.held {
            let route = self.port_route(from, h.port, &h.ports);
            self.send_route(h.sender, route, h.data, h.credit);
        }
        // Lo que se les escriba a los suyos no va a ninguna parte.
        if gone {
            self.ports.forget(NOBODY);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(incognito: bool, site: &str, origin: &str) -> Owner {
        (incognito, (site.to_string(), origin.to_string()))
    }

    /// Cuantos apartados de `o` se admiten hasta que se le rechaza uno.
    fn park(p: &mut ParkedPorts, o: &Owner) -> usize {
        (0..10_000).take_while(|_| p.add(o.clone(), 1, 1, vec![(1, 2)]).is_some()).count()
    }

    #[test]
    fn each_origin_and_site_parks_its_own_share_and_never_evicts() {
        let mut p = ParkedPorts::default();
        let victim = owner(false, "https://b.test", "https://b.test");
        let first = p.add(victim.clone(), 7, 7, vec![(9, 10)]).unwrap();
        let a = |origin: &str| owner(false, "https://a.test", origin);
        assert_eq!(park(&mut p, &a("https://a.test")), MAX_PARKED[0]);
        // Otro origen del mismo sitio, hasta el tope del sitio; uno mas, ninguno.
        assert_eq!(park(&mut p, &a("https://x.a.test")), MAX_PARKED[1] - MAX_PARKED[0]);
        assert_eq!(park(&mut p, &a("https://y.a.test")), 0);
        // Incognito es aparte, y lo de los demas sigue donde estaba.
        assert_eq!(park(&mut p, &owner(true, "https://a.test", "https://a.test")), MAX_PARKED[0]);
        assert!(p.holds(7, 7, 9));
        assert_eq!(p.take(first).map(|x| x.from), Some(7));
    }

    #[test]
    fn all_sites_together_stop_at_the_total() {
        let mut p = ParkedPorts::default();
        let all: usize = (0..20).map(|i| park(&mut p, &owner(false, &format!("s{i}"), "o"))).sum();
        assert_eq!(all, MAX_PARKED[2]);
    }

    #[test]
    fn held_bytes_are_bounded_per_owner() {
        let mut p = ParkedPorts::default();
        let (a, b) = (owner(false, "a", "a"), owner(false, "b", "b"));
        p.add(a, 1, 1, vec![(1, 2)]).unwrap();
        p.add(b, 2, 2, vec![(3, 4)]).unwrap();
        let big = MAX_HELD_BYTES[0] + 1;
        let message = |port, len| Held { sender: 1, port, data: Bytes(vec![0; len]), ports: Vec::new(), credit: None };
        // El primero cabe aunque pase del tope; despues nada mas suyo.
        assert!(p.hold(1, 1, message(1, big)).is_none());
        assert!(p.hold(1, 1, message(1, 1)).is_none());
        // Lo del otro no lo nota.
        assert!(p.hold(2, 2, message(3, 1)).is_none());
        let held: Vec<usize> = p.list.iter().map(|x| x.bytes).collect();
        assert_eq!(held, [big, 1]);
        // Un puerto que ya no esta apartado devuelve el mensaje.
        assert!(p.hold(1, 2, message(1, 1)).is_some());
    }
}
