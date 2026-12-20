//! `beforeunload` de lo que hace el usuario con la pestana (barra de direcciones, historial,
//! recargar, cerrar). Como en Chrome, la pagina solo consigue que el navegador pregunte si el
//! documento que pide confirmar tiene activacion del usuario, y nunca retiene: sus oyentes tienen
//! un plazo en el renderer y aqui no se espera a un renderer mas de [`WAIT`].
//!
//! La activacion la decide el navegador con la entrada que el mismo entrego, y solo cuenta la del
//! documento actual de cada pagina (no la de uno anterior). Como en Chrome (medido): la de un
//! documento vale tambien para los que lo contienen y para los de su mismo origen en la pestana;
//! un clic en la pagina no activa a un marco de otro origen. Un marco aislado sin
//! `allow-modals` nunca pide.
//!
//! Mientras se espera su respuesta, lo que el documento intenta (dialogos, permisos,
//! navegaciones) no sale: tampoco lo deja salir el renderer.

use crate::host::{PageEvent, Processes};
use rsm_protocol::{DocumentId, PageId, ToRenderer, limits, sandbox};
use std::time::{Duration, Instant};

/// Lo que se espera a los renderers.
pub(crate) const WAIT: Duration = Duration::from_secs(1);

struct Pending {
    top: PageId,
    request: u32,
    /// Documentos cuya respuesta cuenta (con activacion), y aun no llego.
    waiting: Vec<(PageId, DocumentId)>,
    until: Instant,
}

#[derive(Default)]
pub(crate) struct BeforeUnload {
    next: u32,
    pending: Vec<Pending>,
}

impl BeforeUnload {
    /// Se espera la respuesta de esta pagina.
    pub(crate) fn waiting(&self, page: PageId) -> bool {
        self.pending.iter().any(|p| p.waiting.iter().any(|w| w.0 == page))
    }
}

impl Processes {
    /// El usuario va a dejar el documento de la pestana `top`: `beforeunload` en sus documentos
    /// (y los de sus marcos) con oyentes. Devuelve `true` si hay que esperar a
    /// [`PageEvent::BeforeUnload`], que dira si preguntar; `false`, seguir ya. Una pregunta
    /// anterior de la misma pestana queda sin efecto.
    pub fn before_unload(&mut self, top: PageId) -> bool {
        self.leave.pending.retain(|p| p.top != top);
        let pages: Vec<PageId> = std::iter::once(top).chain(self.frames.values().filter(|f| f.top == top).filter_map(|f| f.page)).collect();
        let active = self.activated_in(&pages);
        self.leave.next = self.leave.next.wrapping_add(1).max(1);
        let request = self.leave.next;
        let mut waiting = Vec::new();
        for page in pages {
            let Some(doc) = self.pages.get(&page).filter(|p| p.before_unload == Some(p.doc)).map(|p| p.doc) else { continue };
            self.send_page(page, ToRenderer::BeforeUnload { page, request });
            if active.contains(&page) && sandbox::allows(self.frame_sandbox(page), sandbox::MODALS) {
                waiting.push((page, doc));
            }
        }
        if waiting.is_empty() {
            return false;
        }
        self.leave.pending.push(Pending { top, request, waiting, until: Instant::now() + WAIT });
        true
    }

    /// Paginas de `pages` (una pestana) con activacion de su documento actual.
    fn activated_in(&self, pages: &[PageId]) -> Vec<PageId> {
        let origin = |id: PageId| self.pages.get(&id).and_then(|p| p.ctx.as_ref()).map(|c| c.origin.clone()).filter(|o| !o.is_opaque());
        let mut out = Vec::new();
        for &a in pages.iter().filter(|id| self.pages.get(id).is_some_and(|p| p.activated == Some(p.doc))) {
            out.push(a);
            let mut x = a;
            for _ in 0..=limits::MAX_FRAME_DEPTH {
                let Some((_, f)) = self.frame_of(x) else { break };
                x = f.parent;
                out.push(x);
            }
            if let Some(o) = origin(a) {
                out.extend(pages.iter().copied().filter(|&q| origin(q).as_ref() == Some(&o)));
            }
        }
        out
    }

    /// Respuesta del documento `doc` de `page` (ya comprobado que es de su renderer). Solo
    /// cuenta si se esperaba.
    pub(crate) fn before_unload_reply(&mut self, page: PageId, doc: DocumentId, request: u32, wants: bool, out: &mut Vec<PageEvent>) {
        let Some(i) = self.leave.pending.iter().position(|p| p.request == request && p.waiting.contains(&(page, doc))) else { return };
        let p = &mut self.leave.pending[i];
        p.waiting.retain(|w| w.0 != page);
        if wants || p.waiting.is_empty() {
            let top = self.leave.pending.remove(i).top;
            out.push(PageEvent::BeforeUnload { page: top, ask: wants });
        }
    }

    /// Las preguntas fuera de plazo, o sin nadie de quien esperar (paginas cerradas, caidas o que
    /// cambiaron de documento): se sigue sin preguntar.
    pub(crate) fn before_unload_expired(&mut self, out: &mut Vec<PageEvent>) {
        let now = Instant::now();
        let pages = &self.pages;
        self.leave.pending.retain_mut(|p| {
            p.waiting.retain(|w| pages.get(&w.0).is_some_and(|s| s.doc == w.1));
            let done = p.waiting.is_empty() || now >= p.until;
            if done {
                out.push(PageEvent::BeforeUnload { page: p.top, ask: false });
            }
            !done
        });
    }
}
