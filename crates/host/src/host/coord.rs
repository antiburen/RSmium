//! `BroadcastChannel` y Web Locks de las paginas (ver [`crate::coord`]): el ambito lo pone el
//! navegador con lo que sabe del documento, y aqui se reparte lo que sale.

use super::{DocContext, NetContext, PageEvent, Processes, delivery};
use crate::coord::{Client, Key, Out};
use rsm_protocol::{BroadcastOp, DocumentId, LockOp, PageId, ToRenderer};

/// Ambito de un documento: su origen y la particion de `localStorage`, aparte en incognito.
fn key(c: &DocContext, net: &NetContext) -> Key {
    Key { incognito: net.incognito, partition: super::storage_access::storage_partition(c, net), origin: c.origin.clone() }
}

impl Processes {
    fn coord_key(&self, page: PageId) -> Option<Key> {
        let p = self.pages.get(&page)?;
        Some(key(p.ctx.as_ref()?, &p.net))
    }

    pub(super) fn on_broadcast(&mut self, host: u32, page: PageId, doc: DocumentId, ctx: u32, op: BroadcastOp, out: &mut Vec<PageEvent>) {
        let Some(k) = self.coord_key(page) else { return };
        if let Err(e) = self.coord.broadcast(Client { host, page, doc, ctx }, &k, op) {
            return self.violation(host, e, out);
        }
        self.deliver_coord_from(Some(host));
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
    }

    /// Se van los clientes de IndexedDB, Cache Storage, `BroadcastChannel` y Web Locks de la pagina y
    /// su peticion de claves de acceso (su
    /// documento cambia o la pagina se cierra o se pierde).
    pub(crate) fn page_clients_gone(&mut self, page: PageId) {
        self.idb.gone(|c| c.page == page);
        self.cache.gone(|c| c.page == page);
        self.forget_storage(|c| c.page == page);
        self.forget_queued(page);
        self.coord.gone(|c| c.page == page);
        self.passkeys_page_gone(page);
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
        self.deliver_coord();
    }

    /// Envia lo pendiente a los clientes que siguen vivos.
    fn deliver_coord(&mut self) {
        self.deliver_coord_from(None);
    }

    /// Con `sender`, los mensajes de `BroadcastChannel` son suyos (los paga el si esperan).
    fn deliver_coord_from(&mut self, sender: Option<u32>) {
        for o in self.coord.take_out() {
            let (to, m) = match o {
                Out::Message { to, channels, data } => {
                    let data = rsm_protocol::Bytes(data.as_ref().clone());
                    (to, ToRenderer::Broadcast { page: to.page, doc: to.doc, ctx: to.ctx, channels, data })
                }
                Out::Lock { to, event } => (to, ToRenderer::Locks { page: to.page, doc: to.doc, ctx: to.ctx, event }),
            };
            if self.pages.get(&to.page).is_some_and(|p| p.host == to.host && p.doc == to.doc) {
                let payer = match (&m, sender) {
                    (ToRenderer::Broadcast { .. }, Some(s)) => delivery::Payer::Sender(s),
                    _ => delivery::Payer::Receiver(to.host),
                };
                let bytes = match &m {
                    ToRenderer::Broadcast { data, .. } => Some(data.0.len() as u64),
                    _ => None,
                };
                // Lo que no se admite no queda pendiente de quien lo esperaba.
                if !self.deliver(to.host, &m, payer)
                    && let Some(n) = bytes
                {
                    self.coord.returned(to, n);
                }
            }
        }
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
        };
        let k = key(&c, &net);
        assert!(k.incognito);
        assert_eq!(k.partition, super::super::storage_access::storage_partition(&c, &net));
        assert_eq!(k.partition, "https://blog.example");
        let own = DocContext { top_site: Site::from_origin(&c.origin), top_origin: c.origin.clone(), ..c };
        assert_ne!(key(&own, &net), k);
    }
}
