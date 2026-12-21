//! Claves de proceso de los documentos de un grupo aislado. Que documento lo esta y por que, en
//! [`rsm_net::isolation`] y en `docs/ARQUITECTURA.md` (Aislamiento de origen cruzado).

use super::SiteKey;
use rsm_url::{Origin, Url};

pub use rsm_net::isolation::{FEATURE, Isolation};

impl SiteKey {
    /// Clave de un documento de nivel superior: la de su sitio o, si abre un grupo aislado, otra.
    pub fn for_document(url: &Url, headers: &rsm_net::Headers, incognito: bool) -> SiteKey {
        let k = SiteKey::for_url(url, incognito);
        if Isolation::opens_cluster(url, headers) { k.isolate(&url.origin(), None) } else { k }
    }

    /// Clave en un grupo aislado: por origen, con el de nivel superior si es otro (ver `isolated`).
    pub fn isolate(self, origin: &Origin, top: Option<&Origin>) -> SiteKey {
        let site = if origin.is_opaque() { self.site } else { origin.serialize() };
        let within = top.filter(|t| !t.same_origin(origin)).map(Origin::serialize);
        SiteKey { site, within, isolated: true, ..self }
    }
}
