//! Estado de los elementos para las pseudoclases (`:focus`, `:checked`...).

use crate::cx::Cx;
use rsm_css::{ElementState, StateFlags};
use rsm_dom::NodeId;

/// Vista del estado dinamico: lo que conoce este crate (foco, formularios,
/// dialogos) mas lo que conoce el integrador (`hover`, `active`...).
pub(crate) struct StateView<'a> {
    cx: &'a Cx,
}
impl<'a> StateView<'a> {
    pub fn new(cx: &'a Cx) -> Self {
        StateView { cx }
    }
}
impl ElementState for StateView<'_> {
    fn state(&self, node: NodeId) -> StateFlags {
        element_state(self.cx, node)
    }
}

#[doc(hidden)] // interno de rsm-webapi
pub fn element_state(cx: &Cx, node: NodeId) -> StateFlags {
    let mut f = match cx.host.try_borrow() {
        Ok(h) => h.interaction_state(node).0,
        Err(_) => 0,
    };
    // El foco lo decide este crate.
    f &= !(StateFlags::FOCUS.0 | StateFlags::FOCUS_WITHIN.0 | StateFlags::FOCUS_VISIBLE.0);
    let focused = cx.page.try_borrow().ok().and_then(|p| p.focused);
    if let Some(fo) = focused {
        if fo == node {
            f |= StateFlags::FOCUS.0 | StateFlags::FOCUS_WITHIN.0;
            if cx.page.try_borrow().is_ok_and(|p| p.focus_visible) {
                f |= StateFlags::FOCUS_VISIBLE.0;
            }
        } else if let Ok(d) = cx.doc.try_borrow()
            && d.get().ancestors(fo).any(|a| a == node)
        {
            f |= StateFlags::FOCUS_WITHIN.0;
        }
    }
    if cx.page.try_borrow().is_ok_and(|p| p.media.pip.as_ref().is_some_and(|s| s.node == node)) {
        f |= StateFlags::PICTURE_IN_PICTURE.0;
    }
    // Un elemento a pantalla completa tambien es `:modal`.
    if cx.page.try_borrow().is_ok_and(|p| p.fullscreen.contains(node)) {
        f |= StateFlags::FULLSCREEN.0 | StateFlags::MODAL.0;
    }
    if let (Ok(d), Ok(s)) = (cx.doc.try_borrow(), cx.s.try_borrow()) {
        f |= crate::forms::state_flags(cx, d.get(), &s, node);
        if !d.get().is_defined(node) {
            f |= StateFlags::UNDEFINED.0;
        }
    }
    StateFlags(f)
}
