//! IndexedDB de las paginas: la corriente de cada documento va al motor de su perfil con la
//! particion y el origen que fijo el navegador, y las respuestas vuelven troceadas.

use super::{DocContext, NetContext, PageEvent, Processes};
use rsm_protocol::{DocumentId, PageId, ToRenderer, limits};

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
        self.deliver_idb();
    }

    /// Cache Storage: como IndexedDB, con la misma particion (el motor esta en `crate::cache`).
    pub(super) fn on_cache(&mut self, host: u32, page: PageId, doc: DocumentId, ctx: u32, data: &[u8], out: &mut Vec<PageEvent>) {
        let Some(p) = self.pages.get(&page) else { return };
        let Some(c) = p.ctx.as_ref() else { return };
        if c.origin.is_opaque() {
            return self.violation(host, "Cache Storage desde un origen opaco".into(), out);
        }
        let (part, incognito) = (origin_key(c, &p.net), p.net.incognito);
        if let Err(e) = self.cache.receive(incognito, rsm_idb::Client { host, page, doc, ctx }, &part, data) {
            return self.violation(host, e, out);
        }
        self.deliver_cache(out);
    }

    /// Entrega las respuestas de Cache Storage a cada documento que sigue vivo.
    /// Una violacion que detecto el hilo de E/S expulsa al renderer.
    pub(super) fn deliver_cache(&mut self, out: &mut Vec<PageEvent>) {
        for (c, m) in self.cache.messages() {
            match m {
                Err(e) => self.violation(c.host, e, out),
                Ok(m) if self.pages.get(&c.page).is_some_and(|p| p.host == c.host && p.doc == c.doc) => {
                    self.send(c.host, m);
                }
                Ok(_) => {}
            }
        }
    }

    /// Entrega lo que el motor tiene para cada documento que sigue vivo.
    pub(super) fn deliver_idb(&mut self) {
        for (c, bytes) in self.idb.take_out() {
            let alive = self.pages.get(&c.page).is_some_and(|p| p.host == c.host && p.doc == c.doc);
            if !alive {
                continue;
            }
            for chunk in bytes.chunks(limits::MAX_IDB_CHUNK) {
                let m = ToRenderer::Idb { page: c.page, doc: c.doc, ctx: c.ctx, data: rsm_protocol::Bytes(chunk.to_vec()) };
                if !self.send(c.host, m) {
                    break;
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
