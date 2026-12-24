//! Que documento de la pestana tiene el foco. Lo decide el navegador, con el origen que el conoce
//! de cada documento y lo que hizo el usuario, nunca con lo que diga un renderer.
//!
//! Lo mueven el usuario (al pulsar) y los scripts (`focus()`). Lo que pide un script se niega,
//! sin que la pagina se entere, si se lo quitaria a otro origen mientras el usuario escribe (ver
//! [`Processes::may_take_focus`]).

use crate::host::{PageEvent, Processes};
use rsm_protocol::{FocusAt, InputEvent, PageId, Rect, ToRenderer};
use std::time::Instant;

/// El foco de una pestana; solo vale en su pagina de nivel superior.
#[derive(Default)]
pub(crate) struct Tab {
    /// Pagina que tiene el teclado; `None` es la de la propia pestana.
    pub page: Option<PageId>,
    /// La ultima que recibio una pulsacion, una tecla o texto del usuario: mientras la haya, el
    /// usuario esta usando la pestana. Se olvida cuando su documento navega.
    pub used: Option<PageId>,
}

impl Processes {
    /// Entrega a `page` entrada de la pestana. Pulsar y escribir cuentan como gesto del usuario en
    /// ella.
    pub(crate) fn send_user_input(&mut self, page: PageId, event: InputEvent) {
        let gesture =
            matches!(event, InputEvent::MouseDown { .. } | InputEvent::Key { pressed: true, .. } | InputEvent::SystemMediaKey { .. } | InputEvent::Text { .. });
        if gesture && let Some(p) = self.pages.get_mut(&page).filter(|p| p.sees_current()) {
            (p.last_input, p.activated) = (Some(Instant::now()), Some(p.doc));
        }
        // Componer texto tambien es escribir.
        if gesture || matches!(event, InputEvent::ImeStart {} | InputEvent::ImePreedit { .. } | InputEvent::ImeCommit { .. }) {
            let top = self.top_of(page);
            if let Some(t) = self.pages.get_mut(&top) {
                t.tree.focus.used = Some(page);
            }
        }
        self.send_input(page, event);
    }

    /// `page` estrena documento: lo que el usuario hizo en el, o en sus marcos, ya no cuenta.
    pub(crate) fn forget_use(&mut self, page: PageId) {
        let top = self.top_of(page);
        let used = self.pages.get(&top).and_then(|t| t.tree.focus.used);
        if (page == top || used.is_some_and(|u| self.holds(page, u)))
            && let Some(t) = self.pages.get_mut(&top)
        {
            t.tree.focus.used = None;
        }
    }

    /// Un script del documento de `from` pide que el foco pase al de `to`.
    pub(crate) fn request_focus(&mut self, from: PageId, to: PageId, out: &mut Vec<PageEvent>) {
        let top = self.top_of(from);
        let holder = self.focus_page(top);
        if self.top_of(to) != top || to == holder || !self.may_take_focus(top, from, holder) {
            return;
        }
        self.move_focus(top, to, out);
    }

    /// Mientras el usuario usa la pestana, mas estricto que Chrome: quitarle el foco a un documento
    /// solo pueden el mismo, quien lo contiene, los de su origen, los del origen de la pestana y el
    /// que acaba de recibir al usuario. Los demas (un anuncio) no.
    fn may_take_focus(&self, top: PageId, from: PageId, holder: PageId) -> bool {
        let Some(used) = self.pages.get(&top).map(|t| t.tree.focus.used) else { return false };
        let origin = |page: PageId| self.pages.get(&page).and_then(|p| p.ctx.as_ref()).map(|c| &c.origin);
        let alike = |other: PageId| origin(from).is_some_and(|o| origin(other) == Some(o));
        used.is_none() || self.holds(from, holder) || alike(holder) || alike(top) || (used == Some(from) && self.recent_input(from).is_some())
    }

    /// `page` es `inner` o la contiene.
    pub(crate) fn holds(&self, page: PageId, inner: PageId) -> bool {
        let mut at = Some(inner);
        while let Some(p) = at {
            if p == page {
                return true;
            }
            at = self.frame_of(p).map(|f| f.1.parent);
        }
        false
    }

    /// El teclado de la pestana pasa a `to`.
    pub(crate) fn move_focus(&mut self, top: PageId, to: PageId, out: &mut Vec<PageEvent>) {
        if self.focus_page(top) == to {
            return;
        }
        if let Some(t) = self.pages.get_mut(&top) {
            t.tree.focus.page = Some(to);
        }
        self.sync_focus(top);
        self.sw_focus(top);
        if to != top {
            out.push(PageEvent::TextInput { page: top, editable: false, caret: Rect::default() });
        }
    }

    /// Lo que el documento de `page` tiene que ver estando el teclado en `holder`.
    fn focus_seen_by(&self, page: PageId, holder: PageId) -> FocusAt {
        let mut at = holder;
        if at == page {
            return FocusAt::Here {};
        }
        while let Some((_, f)) = self.frame_of(at) {
            if f.parent == page {
                return FocusAt::Child { frame: f.key };
            }
            at = f.parent;
        }
        FocusAt::Elsewhere {}
    }

    /// Cuenta a cada documento de la pestana lo que cambio de donde esta el foco, primero a quien
    /// lo pierde. Un documento nuevo da por hecho que lo tiene si es el de la pestana, y que no en
    /// un marco.
    pub(crate) fn sync_focus(&mut self, top: PageId) {
        let holder = self.focus_page(top);
        let mut changed: Vec<(PageId, FocusAt)> = self
            .tab_pages(top)
            .into_iter()
            .filter_map(|page| {
                let p = self.pages.get(&page).filter(|p| p.ctx.is_some())?;
                let unset = if page == top { FocusAt::Here {} } else { FocusAt::Elsewhere {} };
                let told = p.tree.told_focus.as_ref().filter(|t| t.0 == p.doc).map_or(unset, |t| t.1.clone());
                let at = self.focus_seen_by(page, holder);
                (at != told).then_some((page, at))
            })
            .collect();
        changed.sort_by_key(|c| !matches!(c.1, FocusAt::Elsewhere {}));
        for (page, at) in changed {
            let Some(p) = self.pages.get_mut(&page) else { continue };
            let doc = p.doc;
            p.tree.told_focus = Some((doc, at.clone()));
            self.send_page(page, ToRenderer::FrameFocus { page, doc, at });
        }
    }

    /// Reparte la entrada de una pestana con marcos que no va al raton: el teclado, al documento
    /// con el foco; que la ventana del sistema este delante, a todos.
    pub(crate) fn route_keys(&mut self, top: PageId, event: InputEvent) {
        match event {
            InputEvent::Focus { .. } => {
                for page in self.tab_pages(top) {
                    self.send_input(page, event.clone());
                }
            }
            event => {
                let page = self.focus_page(top);
                self.send_user_input(page, event);
            }
        }
    }
}
