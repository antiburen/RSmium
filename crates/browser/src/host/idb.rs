//! IndexedDB de las paginas: la corriente de cada documento va al motor de su perfil con la
//! particion y el origen que fijo el navegador, y las respuestas vuelven troceadas.

use super::{PageEvent, Processes};
use rsm_protocol::{DocumentId, PageId, ToRenderer, limits};

impl Processes {
    pub(super) fn on_idb(&mut self, host: u32, page: PageId, doc: DocumentId, ctx: u32, data: &[u8], out: &mut Vec<PageEvent>) {
        let Some(p) = self.pages.get(&page) else { return };
        let Some(c) = p.ctx.as_ref() else { return };
        if c.origin.is_opaque() {
            return self.violation(host, "IndexedDB desde un origen opaco".into(), out);
        }
        let origin = (c.top_site.serialize(), c.origin.serialize());
        let incognito = p.net.incognito;
        let client = rsm_idb::Client { host, page, doc, ctx };
        if let Err(e) = self.idb.receive(incognito, client, &origin, data) {
            return self.violation(host, e, out);
        }
        self.deliver_idb();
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
