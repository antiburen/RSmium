//! `BroadcastChannel` y Web Locks de las paginas (ver [`crate::coord`]): el ambito lo pone el
//! navegador con lo que sabe del documento, y aqui se reparte lo que sale.

use super::{DocContext, NetContext, PageEvent, Processes};
use crate::coord::{Client, Held, Key, Out};
use crate::delivery;
use rsm_protocol::{BroadcastOp, Bytes, DocumentId, LockOp, PageId, ToRenderer, limits};
use std::sync::Arc;

/// Ambito de un documento: su origen y la particion de `localStorage`, aparte en incognito.
fn key(c: &DocContext, net: &NetContext) -> Key {
    Key { incognito: net.incognito, partition: super::storage_access::storage_partition(c, net), origin: c.origin.clone() }
}

impl Processes {
    fn coord_key(&self, page: PageId) -> Option<Key> {
        let p = self.pages.get(&page)?;
        Some(key(p.ctx.as_ref()?, &p.net))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn on_broadcast(
        &mut self,
        host: u32,
        page: PageId,
        doc: DocumentId,
        ctx: u32,
        op: BroadcastOp,
        credit: Option<delivery::Credit>,
        out: &mut Vec<PageEvent>,
    ) {
        let Some(k) = self.coord_key(page) else { return };
        let held = credit.map(|c| Arc::new(c) as Held);
        if let Err(e) = self.coord.broadcast(Client { host, page, doc, ctx }, &k, op, held) {
            return self.violation(host, e, out);
        }
        self.deliver_coord();
    }

    pub(super) fn on_locks(&mut self, host: u32, page: PageId, doc: DocumentId, ctx: u32, op: LockOp, out: &mut Vec<PageEvent>) {
        let Some(k) = self.coord_key(page) else { return };
        let client = Client { host, page, doc, ctx };
        // El sitio tiene bloqueados sus datos: el renderer ya lo niega, y uno que no, tampoco
        // consigue el lock.
        if self.pages.get(&page).is_some_and(|p| p.data_blocked) {
            if let LockOp::Request { id, .. } | LockOp::Query { id } = op {
                self.coord.refuse_lock(client, id);
            }
            return self.deliver_coord();
        }
        if let Err(e) = self.coord.locks(client, &k, op) {
            return self.violation(host, e, out);
        }
        self.deliver_coord();
    }

    /// Termino un worker del documento.
    pub(super) fn on_coord_gone(&mut self, host: u32, page: PageId, doc: DocumentId, ctx: u32) {
        self.coord.gone(|c| *c == Client { host, page, doc, ctx });
        self.deliver_coord();
        // Un worker que se va deja de ser cliente; del hilo de un service worker ya se sabe.
        if !self.sw.is_hidden(page) {
            self.sw_worker_gone(rsm_idb::Client { host, page, doc, ctx });
        }
    }

    /// Se van los clientes de IndexedDB, Cache Storage, `BroadcastChannel` y Web Locks de la pagina y
    /// su peticion de claves de acceso (su
    /// documento cambia o la pagina se cierra o se pierde).
    pub(crate) fn page_clients_gone(&mut self, page: PageId) {
        // Y las opacas que se guardaban para su documento.
        self.sw.parked.drop_page(page);
        self.sw_page_gone(page);
        self.document_clients_gone(page);
    }

    /// Lo mismo cuando la pagina sigue y cambia de documento. Los clientes de service workers del
    /// anterior se quedan hasta que `sw_document` apunta el nuevo: recargar no activa la version
    /// que espera.
    pub(crate) fn document_clients_gone(&mut self, page: PageId) {
        self.idb.gone(|c| c.page == page);
        self.cache.gone(|c| c.page == page);
        self.forget_storage(|c| c.page == page);
        self.forget_queued(page);
        self.coord.gone(|c| c.page == page);
        self.shared_gone(|_, p| p == page);
        self.passkeys_page_gone(page);
        self.location_page_gone(page);
        self.gamepads_retain(|_, asking| asking != page);
        self.deliver_coord();
    }

    /// Lo mismo, para todo un renderer que cae.
    pub(crate) fn host_clients_gone(&mut self, host: u32) {
        self.idb.gone(|c| c.host == host);
        self.cache.gone(|c| c.host == host);
        // Su cola se va con el; el motor de IndexedDB deja de contarla.
        self.idb.set_backlog(host, 0);
        self.coord.gone(|c| c.host == host);
        self.passkeys_host_gone(host);
        self.location_host_gone(host);
        self.gamepads_retain(|asking, _| asking != host);
        self.sw_host_gone(host);
        self.shared_host_gone(host);
        self.deliver_coord();
    }

    /// Envia lo pendiente a los clientes que siguen vivos. Lo de `BroadcastChannel` que espere lo
    /// paga quien lo mando, como los mensajes entre ventanas.
    pub(crate) fn deliver_coord(&mut self) {
        // Lo que no se admite deja sitio a otros que esperaban: hasta que no quede nada.
        loop {
            let pending = self.coord.take_out();
            if pending.is_empty() {
                return;
            }
            for o in pending {
                let (to, m) = match o {
                    Out::Message { to, channels, data, from, held } => (to, Ok((channels, data, from, held))),
                    Out::Lock { to, event } => (to, Err(event)),
                };
                if !self.pages.get(&to.page).is_some_and(|p| p.host == to.host && p.doc == to.doc) {
                    continue;
                }
                match m {
                    Ok((channels, data, from, held)) => {
                        let bytes = data.len() as u64;
                        // Lo que no se admite no queda pendiente de quien lo esperaba.
                        if !self.deliver_broadcast(to, channels, &data, from, held) {
                            self.coord.returned(to, bytes);
                        }
                    }
                    Err(event) => {
                        let payer = delivery::Payer::Receiver(to.host);
                        self.deliver(to.host, &ToRenderer::Locks { page: to.page, doc: to.doc, ctx: to.ctx, event }, payer);
                    }
                }
            }
        }
    }

    /// Los datos grandes van en trozos (`MessagePart`) delante del mensaje.
    fn deliver_broadcast(&mut self, to: Client, channels: Vec<u32>, data: &[u8], from: u32, held: Option<Held>) -> bool {
        let payer = delivery::Payer::Sender(from);
        let whole = data.len() as u64;
        let parts = data.len() > limits::MAX_MESSAGE;
        let data = if parts {
            for (i, part) in data.chunks(limits::MAX_MESSAGE).enumerate() {
                if !self.deliver(to.host, &ToRenderer::MessagePart { page: to.page, first: i == 0, data: Bytes(part.to_vec()) }, payer) {
                    return false;
                }
            }
            Bytes(Vec::new())
        } else {
            Bytes(data.to_vec())
        };
        let m = ToRenderer::Broadcast { page: to.page, doc: to.doc, ctx: to.ctx, channels, data };
        let sent = self.deliver_credited(to.host, &m, payer, held);
        if parts {
            self.queued_broadcast_bytes(to.host, whole);
        }
        sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_url::{Site, Url};
    use std::sync::Arc;

    /// El ambito es el de `localStorage`: un marco de otro sitio queda en la particion de su
    /// pagina, e incognito va aparte.
    #[test]
    fn scope_follows_local_storage() {
        let client = rsm_net::Client::new(rsm_net::Config { incognito: true, ..rsm_net::Config::default() }).unwrap();
        let net = NetContext { client, storage: Arc::new(crate::storage::LocalStorage::new()), incognito: true };
        let url = Url::parse("https://widget.example/marco").unwrap();
        let c = DocContext {
            origin: url.origin(),
            top_site: Site::from_url(&Url::parse("https://blog.example/").unwrap()),
            top_origin: Url::parse("https://blog.example/").unwrap().origin(),
            url,
            address_space: rsm_net::AddressSpace::Public,
            isolation: Default::default(),
            policy: Default::default(),
            sandbox: 0,
        };
        let k = key(&c, &net);
        assert!(k.incognito);
        assert_eq!(k.partition, super::super::storage_access::storage_partition(&c, &net));
        assert_eq!(k.partition, "https://blog.example");
        let own = DocContext { top_site: Site::from_origin(&c.origin), top_origin: c.origin.clone(), ..c };
        assert_ne!(key(&own, &net), k);
    }
}
