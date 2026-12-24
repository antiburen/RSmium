//! Dialogos de las paginas (`alert`, `confirm`, `prompt`). El script que abre uno espera en su
//! renderer: **todo** `Dialog` recibido se contesta, se muestre o no, y el que estuviera abierto
//! se cancela cuando su pagina se cierra o carga otro documento.

use super::{PageEvent, Processes};
use rsm_protocol::{DialogKind, DocumentId, PageId, ToBrowser, ToRenderer, limits, sandbox};
use rsm_url::{Origin, Url};

/// Quien habla en el dialogo de un documento, y si es un marco que no es del origen de la pestana
/// (`top`, el del documento de arriba; `None` si el que pregunta es ese): la interfaz lo dice como
/// pagina incrustada, nunca como el sitio de la pestana. Se nombra el origen de la direccion de
/// red del documento, tambien aislado con `sandbox`; si no vino de la red, el suyo, y si es opaco
/// (`data:`) no se nombra ninguno.
pub(crate) fn speaker(top: Option<&Origin>, url: &Url, origin: &Origin) -> (Origin, bool) {
    let named = match url.scheme() {
        "http" | "https" => url.origin(),
        _ => origin.clone(),
    };
    (named, top.is_some_and(|t| !origin.same_origin(t)))
}

impl Processes {
    /// La pagina de la pestana `top` cuyo renderer espera su dialogo (ella o uno de sus marcos).
    fn dialog_owner(&self, top: PageId) -> PageId {
        self.pages.get(&top).and_then(|t| t.tree.dialog).unwrap_or(top)
    }

    /// Los renderers que esperan al usuario: no contestan a los `Ping` y no estan colgados.
    pub(crate) fn hosts_in_dialog(&self) -> Vec<u32> {
        self.pages.values().filter(|p| p.dialog.is_some()).map(|p| p.host).collect()
    }

    /// Un dialogo que pide la pagina `page` del renderer `host_id`.
    pub(super) fn on_dialog(&mut self, host_id: u32, m: ToBrowser, out: &mut Vec<PageEvent>) {
        let ToBrowser::Dialog { page, doc, dialog, kind, message, default_text } = m else { return };
        let refuse = ToRenderer::DialogReply { page, dialog, accepted: false, text: None };
        let Some(p) = self.pages.get(&page) else {
            if self.hosts.get(&host_id).is_some_and(|h| h.closed_pages.contains(&page)) {
                self.send(host_id, refuse);
            } else {
                self.violation(host_id, format!("pagina {page} ajena"), out);
            }
            return;
        };
        if p.host != host_id {
            return self.violation(host_id, format!("pagina {page} de otro renderer"), out);
        }
        if doc > p.doc {
            return self.violation(host_id, format!("documento {doc} desconocido"), out);
        }
        match self.may_open_dialog(page, doc, kind) {
            Some((origin, embedded)) => {
                let framed = self.pages.get(&page).is_some_and(|p| p.tree.link.is_some());
                let top = self.top_of(page);
                if let Some(p) = self.pages.get_mut(&page) {
                    p.dialog = Some(dialog);
                }
                self.set_dialog_owner(top, framed.then_some(page));
                out.push(PageEvent::Dialog { page: top, dialog, kind, message, default_text, origin, embedded });
            }
            None => {
                self.send(host_id, refuse);
            }
        }
    }

    /// Si el documento `doc` de `page` puede abrir ahora un dialogo, lo que se ensena de quien lo
    /// pide ([`speaker`]).
    fn may_open_dialog(&self, page: PageId, doc: DocumentId, kind: DialogKind) -> Option<(String, bool)> {
        let p = self.pages.get(&page)?;
        let ctx = p.ctx.as_ref()?;
        // Ni de un documento ya retirado, ni mientras se le pregunta si se puede salir, ni
        // congelado; el de salida solo lo abre el navegador.
        if doc < p.doc || self.leave.waiting(page) || p.frozen != super::Frozen::No || kind == DialogKind::BeforeUnload {
            return None;
        }
        // Uno a la vez por pestana.
        let top = self.top_of(page);
        if self.pages.iter().any(|(id, x)| x.dialog.is_some() && self.top_of(*id) == top) {
            return None;
        }
        // Como Chrome, un marco de otro origen tambien pregunta; un documento aislado, solo con
        // `allow-modals`.
        if !sandbox::allows(self.frame_sandbox(page), sandbox::MODALS) {
            return None;
        }
        let above = match p.tree.link {
            Some(_) => Some(&self.pages.get(&top)?.ctx.as_ref()?.origin),
            None => None,
        };
        let (named, embedded) = speaker(above, &ctx.url, &ctx.origin);
        Some((named.serialize(), embedded))
    }

    /// La respuesta del usuario (o del navegador) al dialogo `dialog` de la pestana `page`. Si ya
    /// no esta abierto, nada.
    pub fn dialog_reply(&mut self, page: PageId, dialog: u32, accepted: bool, text: Option<String>) {
        let owner = self.dialog_owner(page);
        let Some(p) = self.pages.get_mut(&owner).filter(|p| p.dialog == Some(dialog)) else { return };
        p.dialog = None;
        self.set_dialog_owner(page, None);
        let text = text.map(|t| t.chars().take(limits::MAX_DIALOG_TEXT / 4).collect());
        self.send_page(owner, ToRenderer::DialogReply { page: owner, dialog, accepted, text });
    }

    /// Si el dialogo `dialog` de la pestana `page` sigue esperando respuesta.
    pub fn dialog_waiting(&self, page: PageId, dialog: u32) -> bool {
        self.pages.get(&self.dialog_owner(page)).is_some_and(|p| p.dialog == Some(dialog))
    }

    /// Lo que `page` tuviera abierto queda cancelado.
    pub(crate) fn cancel_dialog(&mut self, page: PageId) {
        let Some(dialog) = self.pages.get_mut(&page).and_then(|p| p.dialog.take()) else { return };
        self.send_page(page, ToRenderer::DialogReply { page, dialog, accepted: false, text: None });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(top: &Origin, url: &str, origin: Option<Origin>) -> (String, bool) {
        let url = Url::parse(url).unwrap();
        let (named, embedded) = speaker(Some(top), &url, &origin.unwrap_or_else(|| url.origin()));
        (named.serialize(), embedded)
    }

    #[test]
    fn a_frame_of_another_origin_speaks_as_embedded_with_its_own_address() {
        let top = Url::parse("https://a.example/x").unwrap().origin();
        assert_eq!(frame(&top, "https://a.example/marco", None), ("https://a.example".into(), false));
        for other in ["http://a.example", "https://b.example", "https://sub.a.example", "https://a.example:444"] {
            assert_eq!(frame(&top, other, None), (other.into(), true));
        }
        // Aislado con `sandbox` (origen opaco) es incrustado aunque venga del sitio de la pestana.
        for host in ["https://a.example", "https://b.example"] {
            assert_eq!(frame(&top, host, Some(Origin::new_opaque())), (host.into(), true));
        }
        // Sin direccion de red no se nombra a nadie.
        assert_eq!(frame(&top, "data:text/html,x", Some(Origin::new_opaque())), ("null".into(), true));
        assert_eq!(frame(&top, "about:srcdoc", Some(Origin::new_opaque())), ("null".into(), true));
        // El documento de arriba no es incrustado.
        let url = Url::parse("https://a.example/").unwrap();
        assert!(!speaker(None, &url, &url.origin()).1);
    }
}
