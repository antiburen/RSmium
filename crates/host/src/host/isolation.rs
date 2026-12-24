//! Claves de proceso de los documentos de nivel superior y de los de un grupo aislado. Que
//! documento esta en un grupo y por que, en [`rsm_net::isolation`] y en `docs/ARCHITECTURE.md`
//! (Aislamiento de origen cruzado).

use super::{Processes, SiteKey};
use rsm_protocol::{PageId, sandbox};
use rsm_url::{Origin, Url};

pub use rsm_net::isolation::Isolation;

impl SiteKey {
    /// Clave de un documento de nivel superior: la de su sitio o, si abre un grupo aislado, otra;
    /// aparte si su CSP lo deja sin su origen. Lo que le imponga ademas su pestana lo pone
    /// [`crate::Processes::tab_document_key`].
    pub fn for_document(url: &Url, headers: &rsm_net::Headers, incognito: bool) -> SiteKey {
        let k = SiteKey::for_url(url, incognito);
        let mut k = if Isolation::opens_cluster(url, headers) { k.isolate(&url.origin(), None) } else { k };
        let csp = crate::csp::document_headers(headers.get_all("content-security-policy"));
        k.sandboxed = !sandbox::allows(sandbox::from_csp(csp.iter().map(String::as_str)), sandbox::SAME_ORIGIN);
        k
    }

    /// Clave en un grupo aislado: por origen, con el de nivel superior si es otro (ver `isolated`).
    pub fn isolate(self, origin: &Origin, top: Option<&Origin>) -> SiteKey {
        let site = if origin.is_opaque() { self.site } else { origin.serialize() };
        let within = top.filter(|t| !t.same_origin(origin)).map(Origin::serialize);
        SiteKey { site, within, isolated: true, ..self }
    }
}

impl Processes {
    /// Pasado el tope de procesos de la pestana `top`, donde va un documento sin su origen: con
    /// otros que tampoco lo tienen, en uno de los que ella ya usa (`hosts` y el suyo), primero uno
    /// de su sitio y si no el que menos documentos lleve. Nunca con uno que lo tenga.
    pub(crate) fn overflow_key(&self, top: PageId, hosts: &std::collections::HashSet<u32>, wanted: &SiteKey) -> Option<SiteKey> {
        let own = self.pages.get(&top).map(|p| p.host);
        hosts
            .iter()
            .copied()
            .chain(own)
            .filter_map(|id| Some((id, self.hosts.get(&id)?)))
            .filter(|(id, h)| {
                let k = &h.key;
                k.sandboxed && k.incognito == wanted.incognito && k.isolated == wanted.isolated && self.by_key.get(k) == Some(id)
            })
            .min_by_key(|(id, h)| (h.key.site != wanted.site, h.pages.len(), *id))
            .map(|(_, h)| h.key.clone())
    }
}
