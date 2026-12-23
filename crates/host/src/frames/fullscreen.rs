//! Pantalla completa. Solo el navegador sabe si una pestana la tiene, que documento la pidio y
//! que elementos de marco hay que poner a pantalla completa para que se vea.
//!
//! Un documento la pide con `ToBrowser::Fullscreen`; el navegador comprueba el gesto del usuario
//! (cada uno vale una vez), que la pagina se ve y que la politica de permisos de cada marco la
//! deja, y pregunta a la interfaz ([`PageEvent::FullscreenRequest`]), que decide. Concedida, pone
//! a pantalla completa el elemento de cada marco contenedor, de fuera adentro, esperando a que
//! cada uno este pintado, y despues contesta a quien la pidio. La salida que decide el navegador
//! (Esc, otra pestana, un dialogo, una navegacion) no espera a ningun renderer: ninguno puede
//! quedarsela.

use crate::host::{PageEvent, Processes, USER_ACTIVATION};
use rsm_net::permissions_policy::Feature;
use rsm_protocol::{DocumentId, PageId, ToRenderer, limits};
use std::collections::VecDeque;

/// Pantalla completa de una pestana (solo cuenta en la pagina de nivel superior).
#[derive(Default)]
pub(crate) struct Tab {
    /// Documento cuyo elemento llena la pantalla.
    owner: Option<PageId>,
    pending: Option<Pending>,
}

struct Pending {
    page: PageId,
    doc: DocumentId,
    request: u32,
    /// La interfaz ya la concedio.
    approved: bool,
    /// Elementos de marco por poner, de fuera adentro: (pagina que contiene, clave).
    chain: VecDeque<(PageId, u32)>,
}

impl Processes {
    /// El documento `doc` pide pantalla completa (`on`) o ha salido de ella.
    pub(crate) fn on_fullscreen(&mut self, page: PageId, doc: DocumentId, request: u32, on: bool, out: &mut Vec<PageEvent>) {
        if on {
            self.request_fullscreen(page, doc, request, out);
        } else {
            self.left_fullscreen(page, doc, request, out);
        }
    }

    fn answer(&mut self, page: PageId, doc: DocumentId, request: u32, on: bool) {
        self.send_page(page, ToRenderer::Fullscreen { page, doc, request, on });
    }

    fn request_fullscreen(&mut self, page: PageId, doc: DocumentId, request: u32, out: &mut Vec<PageEvent>) {
        let top = self.top_of(page);
        let chain = self.fullscreen_chain(page);
        let busy = self.pages.get(&top).is_some_and(|t| t.tree.fullscreen.pending.is_some());
        let Some(p) = self.pages.get_mut(&page) else { return };
        // El gesto del usuario vale una sola vez, y deja de valer al salir (`exit_fullscreen`).
        let gesture = p.last_input.filter(|t| t.elapsed() < USER_ACTIVATION && p.fullscreen_input.is_none_or(|used| *t > used));
        let (Some(chain), Some(gesture), true, false, true) = (chain, gesture, p.visible, busy, request != 0) else {
            return self.answer(page, doc, request, false);
        };
        p.fullscreen_input = Some(gesture);
        // Como Chrome, se ensena el origen de la pestana, no el del marco que llena la pantalla;
        // si la pestana no tiene uno que ensenar, el del documento.
        let shown = |id: PageId| self.pages.get(&id).and_then(|p| p.ctx.as_ref()).map(|c| c.origin.serialize()).filter(|o| o != "null");
        let origin = shown(top).or_else(|| shown(page)).unwrap_or_else(|| "null".into());
        if let Some(t) = self.pages.get_mut(&top) {
            t.tree.fullscreen.pending = Some(Pending { page, doc, request, approved: false, chain });
        }
        out.push(PageEvent::FullscreenRequest { page: top, origin });
    }

    /// Elementos de marco que hay que poner para que se vea `page`; `None` si la politica de
    /// permisos de alguno de sus marcos no deja la pantalla completa.
    fn fullscreen_chain(&self, mut page: PageId) -> Option<VecDeque<(PageId, u32)>> {
        let mut chain = VecDeque::new();
        for _ in 0..=limits::MAX_FRAME_DEPTH {
            let ctx = self.pages.get(&page)?.ctx.as_ref()?;
            if !ctx.policy.enabled(Feature::Fullscreen) {
                return None;
            }
            let Some((_, f)) = self.frame_of(page) else { return Some(chain) };
            chain.push_front((f.parent, f.key));
            page = f.parent;
        }
        None
    }

    /// La interfaz contesta a [`PageEvent::FullscreenRequest`] de la pestana `top`. Concedida, la
    /// pagina ya debe tener el tamano de la pantalla (`resize` antes de esta llamada).
    pub fn fullscreen_reply(&mut self, top: PageId, granted: bool) {
        let Some(t) = self.pages.get_mut(&top) else { return };
        let Some(pending) = t.tree.fullscreen.pending.as_mut().filter(|p| !p.approved) else { return };
        if granted {
            pending.approved = true;
            self.advance_fullscreen(top);
        } else if let Some(p) = t.tree.fullscreen.pending.take() {
            self.answer(p.page, p.doc, p.request, false);
        }
    }

    /// Pone el siguiente elemento de marco, o contesta a quien la pidio.
    fn advance_fullscreen(&mut self, top: PageId) {
        let Some(t) = self.pages.get_mut(&top) else { return };
        let Some(pending) = t.tree.fullscreen.pending.as_ref() else { return };
        if let Some(&(parent, frame)) = pending.chain.front() {
            if let Some(doc) = self.pages.get(&parent).map(|p| p.doc) {
                self.send_page(parent, ToRenderer::FrameFullscreen { page: parent, doc, frame, on: true });
            }
        } else if let Some(p) = t.tree.fullscreen.pending.take() {
            t.tree.fullscreen.owner = Some(p.page);
            self.answer(p.page, p.doc, p.request, true);
        }
    }

    /// El documento de `page` contesta a `FrameFullscreen` sobre el marco `frame` (`on`) o saco su
    /// elemento de la pantalla completa.
    pub(crate) fn on_frame_fullscreen(&mut self, page: PageId, frame: u32, on: bool) {
        let top = self.top_of(page);
        if on {
            let Some(t) = self.pages.get_mut(&top) else { return };
            let Some(pending) = t.tree.fullscreen.pending.as_mut().filter(|p| p.approved) else { return };
            if pending.chain.front() == Some(&(page, frame)) {
                pending.chain.pop_front();
                self.advance_fullscreen(top);
            }
            return;
        }
        let child = self.child_frame(page, frame).and_then(|f| self.frames.get(&f)?.page);
        let Some(child) = child else { return };
        // Lo que habia dentro sale del todo, y la pestana se queda con quien lo contiene.
        self.dismiss_fullscreen(top, child);
        for id in self.pages_within(top, child) {
            self.send_exit(id);
        }
    }

    /// El documento de `page` ya no tiene ningun elemento a pantalla completa.
    fn left_fullscreen(&mut self, page: PageId, doc: DocumentId, request: u32, out: &mut Vec<PageEvent>) {
        if request != 0 {
            self.answer(page, doc, request, false);
        }
        let top = self.top_of(page);
        if page == top {
            if self.pages.get(&top).is_some_and(|t| t.tree.fullscreen.owner.is_some()) {
                self.exit_fullscreen(top);
                out.push(PageEvent::FullscreenEnded { page: top });
            }
        } else if let Some((parent, frame)) = self.frame_of(page).map(|f| (f.1.parent, f.1.key))
            && self.pages.get(&top).is_some_and(|t| t.tree.fullscreen.owner.is_some_and(|o| self.page_within(o, page)))
        {
            // El elemento del marco deja de estar a pantalla completa en quien lo contiene.
            self.dismiss_fullscreen(top, page);
            if let Some(doc) = self.pages.get(&parent).map(|p| p.doc) {
                self.send_page(parent, ToRenderer::FrameFullscreen { page: parent, doc, frame, on: false });
            }
        }
    }

    /// Lo que la pestana tenia o esperaba dentro de `gone` deja de contar: el dueno pasa a ser
    /// quien contiene a `gone`.
    fn dismiss_fullscreen(&mut self, top: PageId, gone: PageId) {
        let parent = self.frame_of(gone).map(|f| f.1.parent);
        let Some(t) = self.pages.get(&top) else { return };
        let owner_inside = t.tree.fullscreen.owner.is_some_and(|o| self.page_within(o, gone));
        let pending_inside = t.tree.fullscreen.pending.as_ref().is_some_and(|p| self.page_within(p.page, gone));
        let Some(t) = self.pages.get_mut(&top) else { return };
        if owner_inside {
            t.tree.fullscreen.owner = parent;
        }
        if pending_inside && let Some(p) = t.tree.fullscreen.pending.take() {
            self.answer(p.page, p.doc, p.request, false);
        }
    }

    /// `ancestor` y las paginas de los marcos que hay dentro de ella.
    fn pages_within(&self, top: PageId, ancestor: PageId) -> Vec<PageId> {
        std::iter::once(ancestor)
            .chain(self.frames.values().filter(|f| f.top == top).filter_map(|f| f.page).filter(|&p| p != ancestor && self.page_within(p, ancestor)))
            .collect()
    }

    /// Ordena a `page` salir del todo, y su ultimo gesto deja de valer para volver a pedirla.
    fn send_exit(&mut self, page: PageId) {
        let Some(p) = self.pages.get_mut(&page) else { return };
        p.fullscreen_input = p.last_input.max(p.fullscreen_input);
        let doc = p.doc;
        self.answer(page, doc, 0, false);
    }

    /// Saca la pestana `top` de la pantalla completa sin esperar a sus renderers. Devuelve si la
    /// tenia o la estaba pidiendo.
    pub fn exit_fullscreen(&mut self, top: PageId) -> bool {
        let Some(t) = self.pages.get_mut(&top) else { return false };
        let had = std::mem::take(&mut t.tree.fullscreen);
        if had.owner.is_none() && had.pending.is_none() {
            return false;
        }
        if let Some(p) = had.pending {
            self.answer(p.page, p.doc, p.request, false);
        }
        for page in self.pages_within(top, top) {
            self.send_exit(page);
        }
        true
    }

    /// El documento de `page` cambia o desaparece: si la pantalla completa (o el puntero) era
    /// suyo o de algo que tenia dentro, la pestana sale de ella.
    pub(crate) fn fullscreen_lost(&mut self, page: PageId) {
        self.pointer_lock_lost(page);
        self.pip_lost(page);
        let top = self.top_of(page);
        let Some(t) = self.pages.get(&top) else { return };
        let held = t.tree.fullscreen.owner.into_iter().chain(t.tree.fullscreen.pending.as_ref().map(|p| p.page));
        if held.into_iter().any(|o| self.page_within(o, page)) && self.exit_fullscreen(top) {
            self.deferred.push(PageEvent::FullscreenEnded { page: top });
        }
    }
}
