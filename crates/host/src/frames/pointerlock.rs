//! Bloqueo del puntero (`requestPointerLock`). Solo el navegador sabe que documento lo tiene:
//! comprueba el gesto del usuario, el aislamiento del marco y que la pestana se ve, pregunta a la
//! interfaz ([`PageEvent::PointerLockRequest`]) y, concedido, le manda todo el raton. Soltarlo no
//! espera a ningun renderer.

use crate::host::{PageEvent, Processes, USER_ACTIVATION};
use rsm_protocol::{DocumentId, PageId, PointerLockResult, ToRenderer, sandbox};
use std::time::Instant;

/// Bloqueo de una pestana (solo cuenta en la pagina de nivel superior).
#[derive(Default)]
pub(crate) struct Tab {
    /// Documento que tiene el puntero.
    pub(crate) owner: Option<PageId>,
    /// Peticion que espera a la interfaz.
    pending: Option<(PageId, DocumentId, u32)>,
}

/// Lo que recuerda cada pagina para volver a pedirlo.
#[derive(Default)]
pub(crate) struct Page {
    /// Este documento lo solto el mismo (`exitPointerLock`): puede volver a pedirlo sin gesto.
    released: Option<DocumentId>,
    /// Cuando se lo quito el navegador: solo vale un gesto posterior.
    revoked: Option<Instant>,
}

impl Processes {
    /// El documento `doc` pide el puntero (`on`) o lo suelta.
    pub(crate) fn on_pointer_lock(&mut self, page: PageId, doc: DocumentId, request: u32, on: bool, unadjusted: bool, out: &mut Vec<PageEvent>) {
        let top = self.top_of(page);
        if !on {
            let held = self.pages.get_mut(&top).is_some_and(|t| {
                let lock = &mut t.tree.pointer_lock;
                let own = lock.owner == Some(page);
                let waiting = lock.pending.is_some_and(|p| p.0 == page);
                if own {
                    lock.owner = None;
                }
                if waiting {
                    lock.pending = None;
                }
                own || waiting
            });
            if held {
                if let Some(p) = self.pages.get_mut(&page) {
                    p.pointer_lock.released = Some(doc);
                }
                out.push(PageEvent::PointerLockEnded { page: top, by_page: true });
            }
            return self.answer_lock(page, doc, request, PointerLockResult::Released);
        }
        if request == 0 {
            return;
        }
        let allowed = sandbox::allows(self.frame_sandbox(page), sandbox::POINTER_LOCK);
        let (owner, waiting) = self.pages.get(&top).map_or((None, false), |t| (t.tree.pointer_lock.owner, t.tree.pointer_lock.pending.is_some()));
        let Some(p) = self.pages.get(&page) else { return };
        let gesture = p.last_input.is_some_and(|t| t.elapsed() < USER_ACTIVATION && p.pointer_lock.revoked.is_none_or(|r| t > r));
        let refused = if !allowed {
            Some(PointerLockResult::Sandboxed)
        } else if !p.visible {
            Some(PointerLockResult::NotFocused)
        } else if owner.is_some_and(|o| o != page) || waiting {
            Some(PointerLockResult::InUse)
        } else if owner.is_none() && !gesture && p.pointer_lock.released != Some(doc) {
            Some(PointerLockResult::NoGesture)
        } else {
            None
        };
        if let Some(result) = refused {
            return self.answer_lock(page, doc, request, result);
        }
        // Como Chrome, se ensena el origen de la pestana, no el del marco que lo pide; si la
        // pestana no tiene uno que ensenar, el del documento.
        let shown = |id: PageId| self.pages.get(&id).and_then(|p| p.ctx.as_ref()).map(|c| c.origin.serialize()).filter(|o| o != "null");
        let origin = shown(top).or_else(|| shown(page)).unwrap_or_else(|| "null".into());
        if let Some(t) = self.pages.get_mut(&top) {
            t.tree.pointer_lock.pending = Some((page, doc, request));
        }
        out.push(PageEvent::PointerLockRequest { page: top, origin, unadjusted });
    }

    fn answer_lock(&mut self, page: PageId, doc: DocumentId, request: u32, result: PointerLockResult) {
        self.send_page(page, ToRenderer::PointerLock { page, doc, request, result });
    }

    /// La interfaz contesta a [`PageEvent::PointerLockRequest`] de la pestana `top`: con
    /// [`PointerLockResult::Locked`] lo concede y con otro, lo niega.
    pub fn pointer_lock_reply(&mut self, top: PageId, result: PointerLockResult) {
        let Some(t) = self.pages.get_mut(&top) else { return };
        let Some((page, doc, request)) = t.tree.pointer_lock.pending.take() else { return };
        if result == PointerLockResult::Locked {
            t.tree.pointer_lock.owner = Some(page);
        }
        self.answer_lock(page, doc, request, result);
    }

    /// Quita el puntero a la pestana `top` (Esc, otra pestana, un dialogo...). Devuelve si lo
    /// tenia o lo estaba pidiendo.
    pub fn release_pointer(&mut self, top: PageId) -> bool {
        let Some(t) = self.pages.get_mut(&top) else { return false };
        let had = std::mem::take(&mut t.tree.pointer_lock);
        let holders = [had.owner, had.pending.map(|p| p.0)];
        for page in holders.into_iter().flatten() {
            let Some(p) = self.pages.get_mut(&page) else { continue };
            p.pointer_lock = Page { released: None, revoked: Some(Instant::now()) };
            let doc = p.doc;
            self.answer_lock(page, doc, 0, PointerLockResult::Released);
        }
        holders.iter().any(Option::is_some)
    }

    /// El documento de `page` cambia o desaparece: si el puntero era suyo o de algo que tenia
    /// dentro, la pestana lo pierde.
    pub(crate) fn pointer_lock_lost(&mut self, page: PageId) {
        let top = self.top_of(page);
        let Some(t) = self.pages.get(&top) else { return };
        let holders = [t.tree.pointer_lock.owner, t.tree.pointer_lock.pending.map(|p| p.0)];
        if holders.into_iter().flatten().any(|o| self.page_within(o, page)) && self.release_pointer(top) {
            self.deferred.push(PageEvent::PointerLockEnded { page: top, by_page: false });
        }
    }
}
