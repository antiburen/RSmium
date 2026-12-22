//! Dialogos de las paginas (`alert`, `confirm`, `prompt`). El script que abre uno espera en su
//! renderer: **todo** `Dialog` recibido se contesta, se muestre o no, y el que estuviera abierto
//! se cancela cuando su pagina se cierra o carga otro documento.

use super::{PageEvent, Processes};
use rsm_protocol::{DialogKind, DocumentId, PageId, ToBrowser, ToRenderer, limits, sandbox};
use rsm_url::{Origin, Url};

/// El origen que cuenta para un dialogo: el de la direccion de red del documento, tambien aislado
/// con `sandbox`; si no vino de la red, el suyo.
fn dialog_origin(url: &Url, origin: &Origin) -> Origin {
    match url.scheme() {
        "http" | "https" => url.origin(),
        _ => origin.clone(),
    }
}

/// Un marco de otro origen no abre dialogos (la frase saldria como si hablase el sitio de la
/// pestana). Los que no tienen origen (`data:`) se dejan, como Chrome.
fn foreign(top: &Origin, frame: &Origin) -> bool {
    !frame.is_opaque() && !frame.same_origin(top)
}

impl Processes {
    /// La pagina de la pestana `top` cuyo renderer espera su dialogo (ella o uno de sus marcos).
    fn dialog_owner(&self, top: PageId) -> PageId {
        self.pages.get(&top).and_then(|t| t.tree.dialog).unwrap_or(top)
    }

    /// Los renderers que esperan al usuario: no contestan a los `Ping` y no estan colgados.
    pub(super) fn hosts_in_dialog(&self) -> Vec<u32> {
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
        let origin = self.may_open_dialog(page, doc, kind);
        match origin {
            Some(origin) => {
                let framed = self.pages.get(&page).is_some_and(|p| p.tree.link.is_some());
                let top = self.top_of(page);
                if let Some(p) = self.pages.get_mut(&page) {
                    p.dialog = Some(dialog);
                }
                self.set_dialog_owner(top, framed.then_some(page));
                out.push(PageEvent::Dialog { page: top, dialog, kind, message, default_text, origin });
            }
            None => {
                self.send(host_id, refuse);
            }
        }
    }

    /// Si el documento `doc` de `page` puede abrir ahora un dialogo, el origen que se ensena.
    fn may_open_dialog(&self, page: PageId, doc: DocumentId, kind: DialogKind) -> Option<String> {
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
        if p.tree.link.is_some() {
            if !sandbox::allows(self.frame_sandbox(page), sandbox::MODALS) {
                return None;
            }
            let above = self.pages.get(&top)?.ctx.as_ref()?;
            if foreign(&dialog_origin(&above.url, &above.origin), &dialog_origin(&ctx.url, &ctx.origin)) {
                return None;
            }
        }
        Some(ctx.origin.serialize())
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

    fn origin(url: &str) -> Origin {
        let url = Url::parse(url).unwrap();
        dialog_origin(&url, &url.origin())
    }

    #[test]
    fn frames_of_another_origin_are_foreign() {
        let top = origin("https://a.example/x");
        assert!(!foreign(&top, &origin("https://a.example/marco")));
        for other in ["http://a.example/", "https://b.example/", "https://sub.a.example/", "https://a.example:444/"] {
            assert!(foreign(&top, &origin(other)), "{other}");
        }
        assert!(!foreign(&top, &Origin::new_opaque()));
        // Aislado con `sandbox` (origen opaco) sigue siendo de la direccion que lo cargo.
        let framed = Url::parse("https://b.example/").unwrap();
        assert!(foreign(&top, &dialog_origin(&framed, &Origin::new_opaque())));
    }
}
