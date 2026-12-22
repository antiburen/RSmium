//! IndexedDB de las paginas: la corriente de cada documento va al motor de su perfil con la
//! particion y el origen que fijo el navegador, y las respuestas vuelven troceadas.

use super::{DocContext, NetContext, PageEvent, Processes, storage_out};
use rsm_cache::Embedder;
use rsm_net::isolation::Coep;
use rsm_protocol::{DocumentId, PageId};

/// Particion y origen de IndexedDB de un documento: la misma particion que `localStorage`
/// (la de su sitio de nivel superior, o la suya si hay excepcion de cookies de terceros).
fn origin_key(c: &DocContext, net: &NetContext) -> rsm_idb::OriginKey {
    (super::storage_access::storage_partition(c, net), c.origin.serialize())
}

impl Processes {
    pub(super) fn on_idb(&mut self, host: u32, page: PageId, doc: DocumentId, ctx: u32, data: &[u8], out: &mut Vec<PageEvent>) {
        let Some(p) = self.pages.get(&page) else { return };
        let Some(c) = p.ctx.as_ref() else { return };
        if c.origin.is_opaque() {
            return self.violation(host, "IndexedDB desde un origen opaco".into(), out);
        }
        let origin = origin_key(c, &p.net);
        let incognito = p.net.incognito;
        let client = rsm_idb::Client { host, page, doc, ctx };
        if let Err(e) = self.idb.receive(incognito, client, &origin, data) {
            return self.violation(host, e, out);
        }
        self.deliver_idb(out);
    }

    /// Cache Storage: como IndexedDB, con la misma particion (el motor esta en `crate::cache`).
    pub(super) fn on_cache(&mut self, host: u32, page: PageId, doc: DocumentId, ctx: u32, data: &[u8], out: &mut Vec<PageEvent>) {
        let Some(p) = self.pages.get(&page) else { return };
        let Some(c) = p.ctx.as_ref() else { return };
        if c.origin.is_opaque() {
            return self.violation(host, "Cache Storage desde un origen opaco".into(), out);
        }
        let (part, incognito) = (origin_key(c, &p.net), p.net.incognito);
        // La COEP que el navegador asigno: la del documento o, si la exige solo el, la del worker
        // (quien manda la llamada lo dice el renderer: nunca rebaja la del documento).
        let own = p.tree.workers.coep(doc, ctx).filter(|_| ctx != 0 && !c.isolation.coep.isolates());
        let embedder = match own.unwrap_or(c.isolation.coep) {
            Coep::UnsafeNone => Embedder::UnsafeNone,
            Coep::RequireCorp => Embedder::RequireCorp,
            Coep::Credentialless => Embedder::Credentialless,
        };
        if let Err(e) = self.cache.receive(incognito, rsm_idb::Client { host, page, doc, ctx }, &part, data, embedder) {
            return self.violation(host, e, out);
        }
        self.deliver_cache(out);
    }

    /// Encola las respuestas de Cache Storage de cada documento que sigue vivo y entrega lo que
    /// cabe. Una violacion que detecto el hilo de E/S expulsa al renderer.
    pub(super) fn deliver_cache(&mut self, out: &mut Vec<PageEvent>) {
        let mut hosts = Vec::new();
        for (c, m) in self.cache.replies() {
            match m {
                Err(e) => self.violation(c.host, e, out),
                // Si ya no hay a quien, el vale se suelta aqui y sus bytes dejan de contar.
                Ok((bytes, credit)) if self.alive(c) => {
                    if let Some(h) = self.hosts.get_mut(&c.host) {
                        h.storage.push_cache(c, bytes, credit);
                        hosts.push(c.host);
                    }
                }
                Ok(_) => {}
            }
        }
        hosts.sort_unstable();
        hosts.dedup();
        for host in hosts {
            self.flush_storage(host);
        }
    }

    /// Lo mismo con lo que el motor de IndexedDB tiene para cada documento.
    pub(super) fn deliver_idb(&mut self, out: &mut Vec<PageEvent>) {
        let mut hosts = Vec::new();
        for (c, bytes) in self.idb.take_out() {
            if self.alive(c)
                && let Some(h) = self.hosts.get_mut(&c.host)
            {
                h.storage.push_idb(c, bytes);
                hosts.push(c.host);
            }
        }
        hosts.sort_unstable();
        hosts.dedup();
        for host in hosts {
            self.flush_storage(host);
            if self.hosts.get(&host).is_some_and(|h| h.storage.idb() > self.idb.max_unsent()) {
                self.violation(host, "IndexedDB: demasiadas respuestas sin recoger".into(), out);
            }
        }
    }

    /// El documento de `c` sigue siendo el de su pagina.
    fn alive(&self, c: rsm_idb::Client) -> bool {
        self.pages.get(&c.page).is_some_and(|p| p.host == c.host && p.doc == c.doc)
    }

    /// Da al canal de `host` lo que quepa de su cola; si queda algo, pide aviso para seguir cuando
    /// se vacie.
    pub(super) fn flush_storage(&mut self, host: u32) {
        let Some(h) = self.hosts.get_mut(&host) else { return };
        h.storage.pump(&h.chan);
        if !h.storage.is_empty() {
            let inbox = self.inbox.clone();
            h.chan.when_below(storage_out::CHANNEL_SHARE / 2, move || inbox.wake());
        }
        self.idb.set_backlog(host, h.storage.idb());
        // Lo que ya tiene margen sigue en la vuelta siguiente, no aqui: la interfaz no se queda
        // ejecutando lecturas al ritmo de un renderer.
        if self.idb.resumable() {
            self.inbox.wake();
        }
    }

    /// Sigue con las respuestas que no cupieron y con las lecturas que esperaban por ellas.
    pub(super) fn pump_storage(&mut self, out: &mut Vec<PageEvent>) {
        let pending: Vec<u32> = self.hosts.iter().filter(|(_, h)| !h.storage.is_empty()).map(|(&id, _)| id).collect();
        for host in pending {
            self.flush_storage(host);
        }
        for (host, e) in self.idb.resume() {
            self.violation(host, e, out);
        }
        if self.idb.has_out() {
            self.deliver_idb(out);
        }
        if self.cache.has_out() {
            self.deliver_cache(out);
        }
    }

    /// Descarta lo encolado para los clientes que cumplen `pred`.
    pub(super) fn forget_storage(&mut self, pred: impl Fn(&rsm_idb::Client) -> bool) {
        for (&id, h) in self.hosts.iter_mut() {
            h.storage.forget(&pred);
            self.idb.set_backlog(id, h.storage.idb());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_url::{Site, Url};
    use std::sync::Arc;

    #[test]
    fn partition_follows_local_storage() {
        let client = rsm_net::Client::new(rsm_net::Config { incognito: true, ..rsm_net::Config::default() }).unwrap();
        let net = NetContext { client, storage: Arc::new(crate::storage::LocalStorage::new()), incognito: true };
        let url = Url::parse("https://widget.example/marco").unwrap();
        let top = Site::from_url(&Url::parse("https://blog.example/").unwrap());
        let c = DocContext {
            origin: url.origin(),
            top_site: top.clone(),
            top_origin: Url::parse("https://blog.example/").unwrap().origin(),
            url,
            address_space: rsm_net::AddressSpace::Public,
            isolation: Default::default(),
            policy: Default::default(),
        };
        // Marco de otro sitio: particionado por el sitio de nivel superior.
        assert_eq!(origin_key(&c, &net), ("https://blog.example".to_string(), "https://widget.example".to_string()));
        // Con excepcion de cookies de terceros para la pagina, usa la suya, como `localStorage`.
        net.client.cookies().allow_third_party(&top, true);
        assert_eq!(origin_key(&c, &net), ("https://widget.example".to_string(), "https://widget.example".to_string()));
        assert_eq!(origin_key(&c, &net).0, super::super::storage_access::storage_partition(&c, &net));
        // Un documento de nivel superior no cambia.
        let own = DocContext { top_site: Site::from_origin(&c.origin), top_origin: c.origin.clone(), ..c };
        assert_eq!(origin_key(&own, &net).0, "https://widget.example");
    }
}
